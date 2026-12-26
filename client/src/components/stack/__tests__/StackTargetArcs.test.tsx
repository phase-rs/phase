import { useState } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, StackEntryDisplay } from "../../../adapter/types.ts";
import { PendingCastHoldCard } from "../../animation/PendingCastHoldCard.tsx";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { StackPanelLeavingContext } from "../stackPanelLeaving.ts";
import { StackTargetArcs } from "../StackTargetArcs.tsx";

vi.mock("../../animation/ResolvedAnimationImage.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../animation/ResolvedAnimationImage.tsx")>();
  const { createElement } = await import("react");
  return { ...actual, ResolvedAnimationImage: () => createElement("span", { "data-animation-face": "" }) };
});
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false, advanceFailedSource: () => {} }),
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
}));

const stack = [buildStackEntry({ id: 7, source_id: 7 })];
function targetDetails(current?: boolean, spell = "Lightning Bolt"): Record<string, StackEntryDisplay> {
  return {
    "7": {
      source_name: spell,
      kind_label: "Spell",
      targets: [{
        target: { Object: 42 },
        label: "Grizzly Bears",
        ...(current !== undefined && { current }),
      }],
    },
  };
}
const details = targetDetails();
function grizzlyBears(incarnation: number): GameObject {
  return gameObjectFactory.withId(42).named("Grizzly Bears").creature(2, 2).onBattlefield()
    .params({ incarnation }).build();
}
function bearsSnapshot(incarnation: number, current?: boolean) {
  return buildGameState({
    objects: buildObjectMap(grizzlyBears(incarnation)),
    battlefield: [42],
    stack,
    derived: { stack_entry_details: targetDetails(current) },
  });
}

function CommittedArcs() {
  const committed = useGameStore((s) => s.gameState?.derived?.stack_entry_details);
  return arcs(false, committed);
}
const representatives = new Map();

function anchor(attribute: string, value: string, x: number): HTMLElement {
  const el = document.createElement("div");
  el.setAttribute(attribute, value);
  el.getBoundingClientRect = () => new DOMRect(x, 100, 10, 10);
  document.body.appendChild(el);
  return el;
}

function arcs(leaving: boolean, detailsByEntry: Record<string, StackEntryDisplay> = details, entries = stack, collapsed = false, active = 7, rows: ReadonlyMap<number, number> = representatives) {
  return (
    <StackPanelLeavingContext.Provider value={leaving}>
      <StackTargetArcs stack={entries} activeEntryId={active} isCollapsed={collapsed}
        detailsByEntry={detailsByEntry} stackEntryRepresentatives={rows} />
    </StackPanelLeavingContext.Provider>
  );
}

/** Lets the arrow layer draw until nothing moves any more. */
const settle = () => act(() => { vi.advanceTimersByTime(800); });
interface Drawn { from: { x: number; y: number }; tip: { x: number; y: number } }
/** Where the arrow is, or undefined while none shows. */
function drawn(key = "7-0"): Drawn | undefined {
  const arrow = document.querySelector(`[data-arrow-key="${key}"]`);
  if (!arrow || Number(arrow.getAttribute("opacity")) === 0) return undefined;
  const numbers = (text: string | null | undefined) => (text?.match(/-?[\d.]+(?:e-?\d+)?/g) ?? []).map(Number);
  const [startX, startY] = numbers(arrow.querySelector("[data-arrow-line]")?.getAttribute("d"));
  const [tipX, tipY] = numbers(arrow.querySelector("[data-arrow-head]")?.getAttribute("transform"));
  return { from: { x: startX, y: startY }, tip: { x: tipX, y: tipY } };
}
const strength = (key = "7-0") => Number(document.querySelector(`[data-arrow-key="${key}"]`)?.getAttribute("opacity"));
/** The arrow ends inside the 10px box whose left edge is at `x`. */
function expectTipOn(x: number) {
  const { tip } = drawn()!;
  expect(tip.x).toBeGreaterThanOrEqual(x);
  expect(tip.x).toBeLessThanOrEqual(x + 10);
  expect(tip.y).toBeGreaterThanOrEqual(100);
  expect(tip.y).toBeLessThanOrEqual(110);
}

describe("StackTargetArcs", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    document.body.innerHTML = "";
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, playerNames: new Map() });
    useAnimationStore.setState({ animationNewState: null, flightVeiledObjectIds: new Set(), flightVeilScopes: new Map() });
  });

  it("hides the arrow when the committed target becomes stale after a blink while mounted", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(1, true) });
    render(<CommittedArcs />);
    settle();
    expect(drawn()).toBeTruthy();

    setGameStoreForTest({ gameState: bearsSnapshot(3, false) });
    settle();
    expect(drawn()).toBeUndefined();
  });

  it("draws no arrow on a late mount whose committed slot says current false", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(3, false) });
    render(<CommittedArcs />);
    settle();
    expect(drawn()).toBeUndefined();
  });

  it.each([true, undefined])("draws a same-ID retarget to the returned anchor after a skipped stale snapshot (current=%s)", (current) => {
    anchor("data-stack-entry", "7", 500);
    const original = anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(1, true) });
    const view = render(<CommittedArcs />);
    settle();
    expectTipOn(100);

    // The Bears went to exile and back, and Lightning Bolt was retargeted
    // before this client received its next snapshot.
    original.remove();
    anchor("data-object-id", "42", 240);
    setGameStoreForTest({ gameState: bearsSnapshot(3, current) });
    settle();
    expectTipOn(240);

    view.unmount();
    render(<CommittedArcs />);
    settle();
    expectTipOn(240);
  });

  it.each([
    { slot: "no longer current", entries: targetDetails(false) },
    { slot: "missing", entries: { "7": { ...details["7"], targets: [] } } },
  ])("hides a veiled target's arrow when its post snapshot slot is $slot", ({ entries }) => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(1, true) });
    render(<CommittedArcs />);
    settle();
    expect(drawn()).toBeTruthy();

    // Keep the object's fields identical: only the post slot authorizes hiding.
    const post = { ...bearsSnapshot(1), derived: { stack_entry_details: entries } };
    act(() => { useAnimationStore.getState().setAnimationNewState(post); });
    expect(drawn()).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(42); });
      settle();
      expect(drawn()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  describe("when an Equipment's ability has resolved", () => {
    const equipping = [buildStackEntry({
      id: 9, source_id: 8,
      kind: { type: "KeywordAction", data: { action: { type: "Equip", data: { equipment: 8, target_creature: 42 } } } },
    })];
    const slots = { ...details, "9": { ...details["7"], source_name: "Bonesplitter", kind_label: "Ability" } };
    const bolt = buildStackEntry({
      id: 7, source_id: 7,
      kind: { type: "Spell", data: { card_id: 7, ability: { targets: [{ Object: 42 }] } } },
    });
    const board = (host: number | null, entries: typeof stack, instantEquip: boolean) => buildGameState({
      objects: buildObjectMap(
        { ...grizzlyBears(1), power: host === null ? 2 : 4, attachments: host === null ? [] : [8] },
        gameObjectFactory.withId(8).named("Bonesplitter").onBattlefield().params({
          card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
          attached_to: host === null ? null : { type: "Object", data: host },
        }).build(),
        // Leonin Shikari lets Equip go on top while Lightning Bolt is still on the stack.
        ...(instantEquip ? [
          gameObjectFactory.withId(10).named("Leonin Shikari").creature(2, 2).onBattlefield().build(),
          gameObjectFactory.withId(7).named("Lightning Bolt").instant().params({ zone: "Stack" }).build(),
        ] : []),
      ),
      battlefield: instantEquip ? [42, 8, 10] : [42, 8],
      stack: entries,
    });

    it.each([
      ["fades at lift-off during panel exit", null, 42, true, true],
      ["fades at lift-off on a local read-forward delivery", null, 42, true, false],
      ["fades at lift-off with another entry still on the stack", null, 42, false, false],
      ["fades with the panel when the Equipment went nowhere", null, null, true, false],
      ["fades with the panel when Equip targets its current host", 42, 42, true, false],
    ] as const)("the arrow %s", (_name, before, after, leaving, paired) => {
      const row = anchor("data-stack-entry", "9", 500);
      anchor("data-object-id", "42", 100);
      const remaining = leaving ? [] : [bolt];
      if (!leaving) anchor("data-stack-entry", "7", 650);
      const entries = [...remaining, ...equipping];
      setGameStoreForTest({ gameState: board(before, entries, !leaving) });
      const view = render(arcs(false, slots, entries, false, 9));
      settle();
      expect(strength("9-0")).toBe(1);
      if (!leaving) expect(strength("7-0")).toBe(0.35);

      const events: GameEvent[] = before !== after && after !== null
        ? [{ type: "Attached", data: { attachment_id: 8, target: { Object: after } } }] : [];
      const gameState = board(after, remaining, !leaving);
      if (events.length) row.style.visibility = "hidden";
      act(() => {
        setGameStoreForTest({ gameState, events, eventsPresented: true, presentedEvents: paired ? new Set(events) : null });
        // Keep the outgoing entry's props while the row exits.
        view.rerender(arcs(leaving, slots, entries, false, 9));
      });
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(strength("9-0")).toBeGreaterThan(0);
      for (let frame = 0; frame < 3; frame++) act(() => { vi.advanceTimersToNextFrame(); });
      expect(strength("9-0")).toBeGreaterThan(0);
      expect(strength("9-0")).toBeLessThan(1);
      if (!leaving) expect(strength("7-0")).toBe(0.35);

      act(() => {
        view.rerender(arcs(leaving, slots, remaining, false, 9));
        setGameStoreForTest({ gameState, events: [], eventsPresented: false, presentedEvents: null });
      });
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(strength("9-0")).toBeGreaterThan(0);
      settle();
      expect(document.querySelector('[data-arrow-key="9-0"]')).toBeNull();
      if (!leaving) expect(strength("7-0")).toBe(0.35);
    });
  });

  it.each([false, true])("keeps the last trigger's arrow hidden with an empty post stack (exit starts with snapshot: %s)", (exitWithSnapshot) => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    const target = { Object: 42 };
    const triggered = [buildStackEntry({
      id: 7,
      source_id: 8,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 8, source_name: "Oblivion Ring", ability: { targets: [target] } },
      },
    })];
    const triggerDetails = {
      "7": {
        source_name: "Oblivion Ring",
        kind_label: "Triggered Ability",
        targets: [{ target, label: "Grizzly Bears" }],
      },
    };
    setGameStoreForTest({ gameState: bearsSnapshot(1) });
    const view = render(arcs(false, triggerDetails, triggered));
    settle();
    expect(drawn()).toBeTruthy();

    const post = buildGameState({
      stack: [],
      objects: buildObjectMap({ ...grizzlyBears(2), zone: "Exile" }),
    });
    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(42); });
      // The exit retains the trigger's props and frozen endpoints.
      act(() => {
        useAnimationStore.getState().setAnimationNewState(post);
        if (exitWithSnapshot) view.rerender(arcs(true, triggerDetails, triggered));
      });
      settle();
      expect(drawn()).toBeUndefined();
      if (!exitWithSnapshot) view.rerender(arcs(true, triggerDetails, triggered));

      act(() => release?.());
      settle();
      expect(drawn()).toBeUndefined();
      act(() => { useAnimationStore.getState().setAnimationNewState(null); });
      settle();
      expect(drawn()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  it("keeps drawing a veiled target's arrow without a post snapshot", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    settle();
    const resting = drawn();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(42); });
      settle();
      expect(drawn()).toEqual(resting);
    } finally {
      act(() => release?.());
    }
  });

  it.each([undefined, true])("draws the arrow for a target whose engine current flag is %s", (current) => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(3, current) });
    render(<CommittedArcs />);
    settle();
    expect(drawn()).toBeTruthy();
  });

  it("draws no arrow from a copied spell not yet lifted off, then follows its flight", async () => {
    const entry = anchor("data-stack-entry", "7", 100);
    anchor("data-object-id", "42", 300);
    entry.setAttribute("data-copy-peel", "waiting");
    render(arcs(false));
    settle();
    expect(drawn()).toBeUndefined();

    // Change only the peel attribute and geometry, as a Web Animation would.
    // The arrow stage has gone idle and must wake without a React render.
    await act(async () => {
      entry.setAttribute("data-copy-peel", "flying");
      entry.getBoundingClientRect = () => new DOMRect(150, 100, 10, 10);
    });
    act(() => vi.advanceTimersByTime(20));
    expect(drawn()?.from).toEqual({ x: 155, y: 105 });
    expectTipOn(300);

    entry.getBoundingClientRect = () => new DOMRect(200, 100, 10, 10);
    act(() => vi.advanceTimersByTime(20));
    expect(drawn()?.from).toEqual({ x: 205, y: 105 });
    expectTipOn(300);
  });

  it("suppresses the arrow while its stack source is veiled and restores it on reveal", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    settle();
    const resting = drawn();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      settle();
      expect(drawn()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
    settle();
    expect(drawn()).toEqual(resting);
  });

  it.each(["hidden for its flight", "folded away"])("shows no arrow for one frame longer than its row, %s", (how) => {
    const row = anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    const view = render(arcs(false));
    settle();
    expect(drawn()).toBeTruthy();
    let release: (() => void) | undefined;
    try {
      if (how === "folded away") {
        row.remove();
        view.rerender(arcs(false, details, stack, true));
      } else {
        row.style.visibility = "hidden";
        act(() => { release = holdFlightVeil(7); });
      }
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(document.querySelector("[data-arrow-key]")).toBeNull();
    } finally {
      act(() => release?.());
    }
  });

  it("points at a pile on the board rather than at the card in a window opened over it", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-grouped-ids", "42", 100);
    render(arcs(false));
    settle();
    expectTipOn(100);
    const viewer = document.createElement("div");
    viewer.setAttribute("aria-modal", "true");
    document.body.append(viewer);
    viewer.append(anchor("data-object-id", "42", 900));
    fireEvent.scroll(window);
    settle();
    expectTipOn(100);
  });

  it("lets go of its old target at once when the new one shows nowhere", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    const view = render(arcs(false));
    settle();
    expectTipOn(100);
    view.rerender(arcs(false, { "7": { ...details["7"], targets: [{ target: { Object: 43 }, label: "Hill Giant" }] } }));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(document.querySelector('[data-arrow-key="7-0"]')).toHaveAttribute("opacity", "0");
  });

  it("keeps its tip on the part of a player's plate beside the stack", () => {
    anchor("data-stack-entry", "7", 500);
    const plate = anchor("data-player-hud", "1", 0);
    plate.getBoundingClientRect = () => new DOMRect(300, 20, 200, 40);
    const panel = anchor("data-stack-panel", "", 0);
    panel.getBoundingClientRect = () => new DOMRect(380, 10, 400, 600);
    render(arcs(false, { "7": { ...details["7"], targets: [{ target: { Player: 1 }, label: "Opponent" }] } }));
    settle();
    const { tip } = drawn()!;
    expect(tip.x).toBeGreaterThan(300);
    expect(tip.x).toBeLessThan(380);
  });

  it("redraws the arrow on a pending-cast hold once landing reveals it without a veil update", () => {
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(0, 0, 800, 700);
    document.body.appendChild(panel);
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", "7");
    entry.getBoundingClientRect = () => new DOMRect(320, 100, 100, 140);
    panel.appendChild(entry);
    anchor("data-player-hud", "1", 100);

    const bolt = gameObjectFactory.withId(7).named("Lightning Bolt").instant().inHand().build();
    setGameStoreForTest({
      gameState: buildGameState({
        objects: buildObjectMap(bolt),
        stack: [buildStackEntry({ id: 7, source_id: 7 })],
        waiting_for: buildManaPaymentWaitingFor(),
        has_pending_cast: true,
        pending_cast: buildPendingCast({ object_id: 7 }),
        derived: {
          stack_entry_details: {
            "7": { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true },
          },
        },
      }),
    });
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map() });
    const boltDetails: Record<string, StackEntryDisplay> = {
      "7": {
        source_name: "Lightning Bolt",
        kind_label: "Spell",
        targets: [{ target: { Player: 1 }, label: "Opponent" }],
      },
    };

    let setFlying: ((next: ReadonlySet<number>) => void) | undefined;
    function HoldHost() {
      const [flying, set] = useState<ReadonlySet<number>>(() => new Set([7]));
      setFlying = set;
      return <PendingCastHoldCard motionEnabled flyingIds={flying} />;
    }

    let releaseFlight: (() => void) | undefined;
    try {
      render(
        <>
          <HoldHost />
          <StackTargetArcs stack={stack} activeEntryId={7} isCollapsed={false}
            detailsByEntry={boltDetails} stackEntryRepresentatives={representatives} />
        </>,
      );
      // The hold owns its own "all" veil; the announcement flight holds the
      // same scope alongside it.
      act(() => { releaseFlight = holdFlightVeil(7); });
      settle();
      const hold = document.querySelector<HTMLElement>('[data-pending-cast-hold="7"]');
      expect(hold).not.toBeNull();
      expect(hold!.style.visibility).toBe("hidden");
      hold!.getBoundingClientRect = () => new DOMRect(320, 100, 100, 140);
      settle();
      expect(drawn()).toBeUndefined();

      // Landing releases the flight's veil (the hold keeps the scope, so no
      // veil store change) and hides the flight, revealing the hold.
      act(() => {
        releaseFlight?.();
        releaseFlight = undefined;
        setFlying?.(new Set());
      });
      settle();
      expect(drawn()).toBeTruthy();
    } finally {
      act(() => releaseFlight?.());
    }
  });

  it("keeps the arrow hidden through a departing panel's exit after its veil is released", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    const bear = gameObjectFactory.withId(42).named("Grizzly Bears").creature(2, 2).onBattlefield().build();
    setGameStoreForTest({ gameState: buildGameState({ objects: buildObjectMap(bear) }) });
    const view = render(arcs(false));
    settle();
    expect(drawn()).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      settle();
      expect(drawn()).toBeUndefined();
      // Lightning Bolt's row veil is latched as the panel leaves for Grizzly Bears.
      view.rerender(arcs(true));
      act(() => release?.());
      settle();
      expect(drawn()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  it("keeps the arrow visible for a stack-exempt veil", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    settle();
    const resting = drawn();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7, "except-Stack"); });
      settle();
      expect(drawn()).toEqual(resting);
    } finally {
      act(() => release?.());
    }
  });

  it("anchors the arrow on a drawn pending-cast hold while its veil replaces the entry", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    settle();
    expect(drawn()).toBeTruthy();

    const hold = anchor("data-pending-cast-hold", "7", 320);
    let release: (() => void) | undefined;
    let flight: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      settle();
      // Source endpoint is the held copy's centre (325, 105), not the veiled entry's.
      expect(drawn()?.from).toEqual({ x: 325, y: 105 });

      // A real flight hides the held copy; its veil still hides the arrow.
      hold.style.visibility = "hidden";
      act(() => { flight = holdFlightVeil(7, "except-Stack"); });
      settle();
      expect(drawn()).toBeUndefined();
    } finally {
      hold.remove();
      act(() => { flight?.(); release?.(); });
    }
  });

  it.each([[0.4, 10], [0.04, 100]])("follows a target that moves %s px a frame", (step, frames) => {
    anchor("data-stack-entry", "7", 500);
    const target = anchor("data-object-id", "42", 100);
    let x = 100;
    target.getBoundingClientRect = () => new DOMRect(x, 100, 10, 10);
    render(arcs(false));
    settle();
    for (let frame = 0; frame < frames; frame++) {
      x += step;
      // What the moving card's own style change tells the layer.
      fireEvent.scroll(window);
      act(() => { vi.advanceTimersToNextFrame(); });
    }
    settle();
    expectTipOn(x);
  });

  it("follows a target that moves to a pile", () => {
    anchor("data-stack-entry", "7", 500);
    const permanent = anchor("data-object-id", "42", 100);
    render(arcs(false));
    settle();
    expectTipOn(100);

    permanent.remove();
    anchor("data-grouped-ids", "42", 900);
    fireEvent.scroll(window);
    settle();
    expectTipOn(900);
  });

  it("goes when the panel leaves, also if a pile answers for its target by then", () => {
    anchor("data-stack-entry", "7", 500);
    const permanent = anchor("data-object-id", "42", 100);
    const view = render(arcs(false));
    settle();
    expect(drawn()).toBeTruthy();

    view.rerender(arcs(true));
    permanent.remove();
    anchor("data-grouped-ids", "42", 900);
    for (let frame = 0; frame < 20; frame++) {
      act(() => { vi.advanceTimersToNextFrame(); });
      const { tip } = drawn() ?? {};
      if (tip) expect(tip.x).toBeLessThan(200);
    }
    settle();
    expect(document.querySelector("[data-arrow-key]")).toBeNull();
  });

  it("keeps its element and glides when the spell gets another target", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    anchor("data-object-id", "43", 900);
    const view = render(arcs(false));
    settle();
    const element = document.querySelector('[data-arrow-key="7-0"]');

    view.rerender(arcs(false, { "7": { ...details["7"], targets: [{ target: { Object: 43 }, label: "Hill Giant" }] } }));
    act(() => { vi.advanceTimersToNextFrame(); });
    act(() => { vi.advanceTimersToNextFrame(); });
    const between = drawn()!.tip.x;
    expect(between).toBeGreaterThan(100);
    expect(between).toBeLessThan(900);
    settle();
    expectTipOn(900);
    expect(document.querySelector('[data-arrow-key="7-0"]')).toBe(element);
  });

  it("shows the spell that resolves next at full strength and the ones below it faintly", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-stack-entry", "8", 520);
    anchor("data-object-id", "42", 100);
    const both = { ...details, "8": details["7"] };
    const entries = [buildStackEntry({ id: 8, source_id: 8 }), ...stack];
    render(arcs(false, both, entries));
    settle();
    expect(strength("7-0")).toBe(1);
    expect(strength("8-0")).toBe(0.35);
  });

  it("keeps its strength while the mouse only passes another spell, and changes once it rests there", () => {
    vi.useFakeTimers();
    for (const id of [7, 8]) anchor("data-stack-entry", String(id), 500);
    anchor("data-object-id", "42", 100);
    const both = { ...details, "8": details["7"] };
    const entries = [buildStackEntry({ id: 8, source_id: 8 }), ...stack];
    const frames = (ms: number) => {
      const seen = new Set<number>();
      for (let passed = 0; passed < ms; passed += 16) {
        act(() => { vi.advanceTimersToNextFrame(); });
        seen.add(strength("7-0"));
      }
      return [...seen];
    };
    const view = render(arcs(false, both, entries));
    settle();
    view.rerender(arcs(false, both, entries, false, 8));
    expect(frames(150)).toEqual([1]);
    view.rerender(arcs(false, both, entries));
    expect(frames(800)).toEqual([1]);

    view.rerender(arcs(false, both, entries, false, 8));
    // Once for the rest to run out, once more for the arrows to follow it.
    settle();
    settle();
    expect(strength("7-0")).toBe(0.35);
    expect(strength("8-0")).toBe(1);
  });

  it("brightens the next spell's arrow at once when the one above it has gone", () => {
    vi.useFakeTimers();
    for (const id of [7, 8]) anchor("data-stack-entry", String(id), 500);
    anchor("data-object-id", "42", 100);
    const both = { ...details, "8": details["7"] };
    const below = buildStackEntry({ id: 8, source_id: 8 });
    const view = render(arcs(false, both, [below, ...stack]));
    settle();
    view.rerender(arcs(false, both, [below], false, 8));
    for (let count = 0; count < 3; count++) act(() => { vi.advanceTimersToNextFrame(); });
    expect(strength("8-0")).toBeGreaterThan(0.35);
  });

  it("ends on the part of the target that the stack panel leaves in view", () => {
    anchor("data-stack-entry", "7", 500);
    const target = anchor("data-object-id", "42", 100);
    target.getBoundingClientRect = () => new DOMRect(100, 100, 200, 100);
    const panel = anchor("data-stack-panel", "", 0);
    panel.getBoundingClientRect = () => new DOMRect(160, 90, 600, 500);
    render(arcs(false));
    settle();
    expect(drawn()!.tip.x).toBeGreaterThan(100);
    expect(drawn()!.tip.x).toBeLessThan(160);
  });

  /** A card with its name in a bar along its top. */
  function named(id: string, box: DOMRect) {
    const card = anchor("data-object-id", id, 0);
    card.setAttribute("data-permanent-card", id);
    card.getBoundingClientRect = () => box;
    const name = document.createElement("div");
    name.setAttribute("data-card-label", "name");
    name.getBoundingClientRect = () => new DOMRect(box.x, box.y, box.width, 20);
    card.append(name);
    return card;
  }
  const maskPath = (index: number) => document.querySelectorAll("mask path")[index].getAttribute("d");

  it("stays whole over the panel, whatever names lie hidden under it", () => {
    anchor("data-stack-entry", "7", 500);
    named("42", new DOMRect(100, 300, 100, 100));
    named("43", new DOMRect(500, 95, 100, 100));
    const panel = anchor("data-stack-panel", "", 0);
    panel.getBoundingClientRect = () => new DOMRect(480, 90, 200, 300);
    render(arcs(false));
    settle();
    expect(maskPath(1), "only the name in view").toBe("M100.0 300.0L200.0 300.0L200.0 320.0L100.0 320.0Z");
    expect(maskPath(2), "the panel's own box").toBe("M480.0 90.0L680.0 90.0L680.0 390.0L480.0 390.0Z");
  });

  it("lands on a tilted card itself where the panel leaves only an edge of it", () => {
    anchor("data-stack-entry", "7", 500);
    // A 100 by 140 card around (200, 300), tapped by 12 degrees: its bounds are wider than it is.
    const turn = 12 * Math.PI / 180;
    const [width, height] = [100 * Math.cos(turn) + 140 * Math.sin(turn), 100 * Math.sin(turn) + 140 * Math.cos(turn)];
    const tapped = anchor("data-object-id", "42", 0);
    tapped.style.transform = "rotate(12deg)";
    Object.defineProperty(tapped, "offsetWidth", { value: 100 });
    Object.defineProperty(tapped, "offsetHeight", { value: 140 });
    tapped.getBoundingClientRect = () => new DOMRect(200 - width / 2, 300 - height / 2, width, height);
    // The panel covers all but the leftmost 15px of those bounds.
    const edge = 200 - width / 2 + 15;
    anchor("data-stack-panel", "", 0).getBoundingClientRect = () => new DOMRect(edge, 0, 600, 700);
    render(arcs(false));
    settle();
    const { tip } = drawn()!;
    expect(tip.x, "outside the panel").toBeLessThan(edge);
    const [dx, dy] = [tip.x - 200, tip.y - 300];
    expect(Math.abs(dx * Math.cos(turn) + dy * Math.sin(turn)), "across the card").toBeLessThanOrEqual(50);
    expect(Math.abs(dy * Math.cos(turn) - dx * Math.sin(turn)), "along the card").toBeLessThanOrEqual(70);
  });

  it.each(["a scrolling row", "a creature row"])("lands on a tilted card that %s cuts and the panel covers", (kind) => {
    anchor("data-stack-entry", "7", 500);
    const turn = 12 * Math.PI / 180;
    const [width, height] = [100 * Math.cos(turn) + 140 * Math.sin(turn), 100 * Math.sin(turn) + 140 * Math.cos(turn)];
    const tapped = anchor("data-object-id", "42", 0);
    tapped.style.transform = "rotate(12deg)";
    Object.defineProperty(tapped, "offsetWidth", { value: 100 });
    Object.defineProperty(tapped, "offsetHeight", { value: 140 });
    tapped.getBoundingClientRect = () => new DOMRect(200 - width / 2, 300 - height / 2, width, height);
    // Its row scrolls and ends 60px below the card's middle.
    const row = document.createElement("div");
    if (kind === "a creature row") row.setAttribute("data-card-swing-clip", "");
    else row.style.overflowY = "auto";
    row.getBoundingClientRect = () => new DOMRect(0, 100, 800, 260);
    tapped.replaceWith(row);
    row.append(tapped);
    const edge = 200 - width / 2 + 15;
    anchor("data-stack-panel", "", 0).getBoundingClientRect = () => new DOMRect(edge, 0, 600, 700);
    render(arcs(false));
    settle();
    const { tip } = drawn()!;
    expect(tip.x, "outside the panel").toBeLessThan(edge);
    expect(tip.y, "inside the row").toBeLessThanOrEqual(360);
    const [dx, dy] = [tip.x - 200, tip.y - 300];
    expect(Math.abs(dx * Math.cos(turn) + dy * Math.sin(turn)), "across the card").toBeLessThanOrEqual(50);
    expect(Math.abs(dy * Math.cos(turn) - dx * Math.sin(turn)), "along the card").toBeLessThanOrEqual(70);
  });

  it("shows its head on the only strip of the target in view, though the name is there", () => {
    anchor("data-stack-entry", "7", 500);
    named("42", new DOMRect(100, 100, 100, 100));
    const panel = anchor("data-stack-panel", "", 0);
    panel.getBoundingClientRect = () => new DOMRect(50, 118, 600, 300);
    render(arcs(false));
    settle();
    expect(drawn()!.tip.y).toBeLessThan(118);
    expect(maskPath(1)).toBe("");
  });

  it("glides to another part of its target when the panel's edge passes", () => {
    anchor("data-stack-entry", "7", 500);
    const target = anchor("data-object-id", "42", 100);
    target.getBoundingClientRect = () => new DOMRect(100, 100, 200, 100);
    let left = 180;
    const panel = anchor("data-stack-panel", "", 0);
    panel.getBoundingClientRect = () => new DOMRect(left, 90, 60, 500);
    render(arcs(false));
    settle();
    const before = drawn()!.tip.x;
    expect(before).toBeLessThan(180);
    left = 150;
    act(() => { document.dispatchEvent(new Event("scroll")); vi.advanceTimersToNextFrame(); });
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(drawn()!.tip.x - before).toBeLessThan(60);
    settle();
    expect(drawn()!.tip.x).toBeGreaterThan(210);
  });

  interface Scene { spell: string; target: () => void; entries: typeof stack }
  const bolt: Scene = { spell: "Lightning Bolt", target: () => anchor("data-object-id", "42", 100), entries: stack };
  // Counterspell's target is a row of the stack, Disentomb's a card in the graveyard pile.
  const counterspell: Scene = { spell: "Counterspell", target: () => anchor("data-stack-entry", "42", 100), entries: [buildStackEntry({ id: 42, source_id: 42 }), ...stack] };
  const disentomb: Scene = { spell: "Disentomb", target: () => anchor("data-grouped-ids", "42", 100), entries: stack };
  /** The spell's arrow to `target`, watched from before the resolution until after it: how often it came and went. */
  function watched(target: { Object: number } | { Player: number }, coming: Partial<GameState>, shown: GameObject = grizzlyBears(1), scene: Scene = bolt) {
    anchor("data-stack-entry", "7", 500);
    scene.target();
    anchor("data-player-hud", "1", 700);
    const slots = { "7": { ...targetDetails(undefined, scene.spell)["7"], targets: [{ target, label: "it" }] } };
    const state = buildGameState({ objects: buildObjectMap(shown), stack: scene.entries });
    setGameStoreForTest({ gameState: state });
    const view = render(arcs(false, slots, scene.entries, false, 7, new Map(scene.entries.map(({ id }) => [id, id]))));
    let seen = false;
    const count = { came: 0, went: 0 };
    const look = () => {
      for (let frame = 0; frame < 40; frame++) {
        act(() => { vi.advanceTimersByTime(16); });
        const now = drawn() !== undefined;
        if (now !== seen) count[now ? "came" : "went"] += 1;
        seen = now;
      }
    };
    look();
    let release: (() => void) | undefined;
    act(() => {
      // The coming state no longer has the spell: it has resolved there.
      useAnimationStore.getState().setAnimationNewState(buildGameState({ objects: buildObjectMap(shown), stack: [], ...coming }));
      if ("Object" in target) release = holdFlightVeil(target.Object);
    });
    look();
    // The card is shown again while the spell is still on the stack.
    act(() => { release?.(); useAnimationStore.getState().setAnimationNewState(null); });
    look();
    return { ...count, view, look };
  }
  const gone = { came: 1, went: 1 };
  const stays = { came: 1, went: 0 };
  const objectsOf = (...list: GameObject[]) => ({ objects: buildObjectMap(...list) });

  it("lets a dying target's arrow go once, though the card shows again before the spell has left", () => {
    const { came, went } = watched({ Object: 42 }, objectsOf({ ...grizzlyBears(2), zone: "Graveyard" }));
    expect({ came, went }).toEqual(gone);
  });

  it("keeps a surviving target's arrow while the spell resolves", () => {
    // Shock's 2 damage leaves a 3/3 alive.
    const giant = gameObjectFactory.withId(42).named("Hill Giant").creature(3, 3).onBattlefield().params({ incarnation: 1 }).build();
    const { came, went } = watched({ Object: 42 }, {}, giant, { ...bolt, spell: "Shock" });
    expect({ came, went }).toEqual(stays);
  });

  // Unsummon returns a creature to its owner's hand, Cloudshift exiles one and returns it at
  // once, and a token that Lightning Bolt kills is gone altogether.
  const onBears = (spell: string): Scene => ({ ...bolt, spell });
  it.each([
    ["bounced", onBears("Unsummon"), objectsOf({ ...grizzlyBears(2), zone: "Hand" }), grizzlyBears(1)],
    ["flickered", onBears("Cloudshift"), objectsOf(grizzlyBears(2)), grizzlyBears(1)],
    ["gone, as a killed token is,", bolt, objectsOf(), { ...grizzlyBears(1), is_token: true }],
  ])("lets the arrow of a %s target go once", (_, scene, coming, shown) => {
    const { came, went } = watched({ Object: 42 }, coming, shown, scene);
    expect({ came, went }).toEqual(gone);
  });

  const shockOnStack: GameObject = { ...gameObjectFactory.withId(42).named("Shock").instant().params({ incarnation: 1 }).build(), zone: "Stack" };
  const deadBears: GameObject = { ...grizzlyBears(1), zone: "Graveyard" };
  it.each([
    ["Shock that Counterspell counters", counterspell, shockOnStack, "Graveyard"],
    ["Grizzly Bears that Disentomb returns", disentomb, deadBears, "Hand"],
  ] as const)("judges %s by the zone it was in", (_, scene, shown, to) => {
    // First the spell leaves without doing anything, countered itself: its target stays where it was.
    expect(watched({ Object: 42 }, { ...objectsOf(shown), stack: scene.entries.filter(({ id }) => id !== 7) }, shown, scene)).toMatchObject(stays);
    cleanup();
    document.body.innerHTML = "";
    expect(watched({ Object: 42 }, objectsOf({ ...shown, zone: to, incarnation: 2 }), shown, scene)).toMatchObject(gone);
  });

  it.each([
    ["only hit", {}],
    ["out of the game", { eliminated_players: [1] }],
  ])("keeps the arrow to a player who is %s until the spell's row goes", (_, coming) => {
    expect(watched({ Player: 1 }, coming)).toMatchObject(stays);
  });

  it("draws the arrow again when the next board still has the target, as after a cancelled cast", () => {
    const { look } = watched({ Object: 42 }, objectsOf({ ...grizzlyBears(2), zone: "Graveyard" }));
    expect(drawn()).toBeUndefined();
    act(() => { useGameStore.setState((s) => ({ lastCommittedSeq: s.lastCommittedSeq + 1 })); });
    look();
    expect(drawn()).toBeTruthy();
  });

  it("forgets the departed target once its spell has left the stack", () => {
    const { view, look } = watched({ Object: 42 }, objectsOf({ ...grizzlyBears(2), zone: "Graveyard" }));
    expect(drawn()).toBeUndefined();
    const slots = { "7": { ...details["7"], targets: [{ target: { Object: 42 }, label: "it" }] } };
    view.rerender(arcs(false, slots, []));
    look();
    view.rerender(arcs(false, slots));
    look();
    expect(drawn()).toBeTruthy();
  });

  it("gives each target its own arrow's end: one dies, the other stays", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    anchor("data-object-id", "43", 300);
    const giant = gameObjectFactory.withId(43).named("Hill Giant").creature(3, 3).onBattlefield().build();
    const slots = { "7": { ...targetDetails(undefined, "Arc Trail")["7"], targets: [{ target: { Object: 42 }, label: "Grizzly Bears" }, { target: { Object: 43 }, label: "Hill Giant" }] } };
    setGameStoreForTest({ gameState: buildGameState({ objects: buildObjectMap(grizzlyBears(1), giant), stack }) });
    render(arcs(false, slots));
    settle();
    let release: (() => void)[] = [];
    act(() => {
      useAnimationStore.getState().setAnimationNewState(buildGameState({ objects: buildObjectMap({ ...grizzlyBears(2), zone: "Graveyard" }, giant), stack: [] }));
      release = [holdFlightVeil(42), holdFlightVeil(43)];
    });
    settle();
    expect([drawn("7-0"), drawn("7-1")].map(Boolean)).toEqual([false, true]);
    act(() => { release.forEach((done) => done()); useAnimationStore.getState().setAnimationNewState(null); });
    settle();
    expect([drawn("7-0"), drawn("7-1")].map(Boolean)).toEqual([false, true]);
  });

  it("draws one arrow for each target, a player among them", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    anchor("data-player-hud", "1", 700);
    render(arcs(false, { "7": { ...targetDetails(undefined, "Arc Trail")["7"], targets: [...targetDetails(undefined, "Arc Trail")["7"].targets!, { target: { Player: 1 }, label: "Opponent" }] } }));
    settle();
    expectTipOn(100);
    const plate = drawn("7-1")!.tip;
    expect(plate.x < 700 || plate.x > 710 || plate.y < 100 || plate.y > 110, "it stops at the plate's edge").toBe(true);
  });
});

import { useState } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, StackEntryDisplay } from "../../../adapter/types.ts";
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
function targetDetails(current?: boolean): Record<string, StackEntryDisplay> {
  return {
    "7": {
      source_name: "Lightning Bolt",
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

function arcs(leaving: boolean, detailsByEntry: Record<string, StackEntryDisplay> = details, entries = stack) {
  return (
    <StackPanelLeavingContext.Provider value={leaving}>
      <StackTargetArcs stack={entries} activeEntryId={7} isCollapsed={false}
        detailsByEntry={detailsByEntry} stackEntryRepresentatives={representatives} />
    </StackPanelLeavingContext.Provider>
  );
}

const path = () => document.querySelector("path[marker-end]")?.getAttribute("d");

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
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

    setGameStoreForTest({ gameState: bearsSnapshot(3, false) });
    expect(path()).toBeUndefined();
  });

  it("draws no arrow on a late mount whose committed slot says current false", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(3, false) });
    render(<CommittedArcs />);
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeUndefined();
  });

  it.each([true, undefined])("draws a same-ID retarget to the returned anchor after a skipped stale snapshot (current=%s)", (current) => {
    anchor("data-stack-entry", "7", 500);
    const original = anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(1, true) });
    const view = render(<CommittedArcs />);
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toMatch(/ 105 105$/);

    // The Bears went to exile and back, and Lightning Bolt was retargeted
    // before this client received its next snapshot.
    original.remove();
    anchor("data-object-id", "42", 240);
    setGameStoreForTest({ gameState: bearsSnapshot(3, current) });
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toMatch(/ 245 105$/);

    view.unmount();
    render(<CommittedArcs />);
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toMatch(/ 245 105$/);
  });

  it.each([
    { slot: "no longer current", entries: targetDetails(false) },
    { slot: "missing", entries: { "7": { ...details["7"], targets: [] } } },
  ])("hides a veiled target's arrow when its post snapshot slot is $slot", ({ entries }) => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(1, true) });
    render(<CommittedArcs />);
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

    // Keep the object's fields identical: only the post slot authorizes hiding.
    const post = { ...bearsSnapshot(1), derived: { stack_entry_details: entries } };
    act(() => { useAnimationStore.getState().setAnimationNewState(post); });
    expect(path()).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(42); });
      expect(path()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  describe("when an Equipment's ability has resolved and the panel leaves", () => {
    const equipping = [buildStackEntry({ id: 9, source_id: 8 })];
    const slots = { "9": { ...details["7"], source_name: "Bonesplitter", kind_label: "Ability" } };
    const board = (host: number | null) => buildGameState({
      objects: buildObjectMap(
        grizzlyBears(1),
        Object.assign(gameObjectFactory.withId(8).named("Bonesplitter").onBattlefield().build(),
          { attached_to: host === null ? null : { type: "Object" as const, data: host } }),
      ),
      battlefield: [42, 8],
    });

    it.each([
      ["leaves with the Equipment that moved onto its target", null, 42, false, true],
      ["leaves with the Equipment on a local read-forward delivery", null, 42, false, false],
      ["stays with the panel when the Equipment went nowhere", null, null, true, false],
      ["stays with the panel when Equip targets its current host", 42, 42, true, false],
    ])("the arrow %s", (_name, before, after, drawn, paired) => {
      anchor("data-stack-entry", "9", 500);
      anchor("data-object-id", "42", 100);
      setGameStoreForTest({ gameState: board(before) });
      const view = render(arcs(false, slots, equipping));
      act(() => { vi.advanceTimersByTime(400); });
      expect(path()).toBeTruthy();

      const events: GameEvent[] = before !== after && after !== null
        ? [{ type: "Attached", data: { attachment_id: 8, target: { Object: after } } }] : [];
      const gameState = board(after);
      setGameStoreForTest({ gameState, events, eventsPresented: true, presentedEvents: paired ? new Set(events) : null });
      view.rerender(arcs(true, slots, equipping));
      expect(path() !== undefined).toBe(drawn);
      setGameStoreForTest({ gameState, events: [], eventsPresented: false, presentedEvents: null });
      act(() => { vi.advanceTimersByTime(200); });
      expect(path() !== undefined).toBe(drawn);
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
    const view = render(arcs(false, triggerDetails, triggered));
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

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
      expect(path()).toBeUndefined();
      if (!exitWithSnapshot) view.rerender(arcs(true, triggerDetails, triggered));

      act(() => release?.());
      expect(path()).toBeUndefined();
      act(() => { useAnimationStore.getState().setAnimationNewState(null); });
      expect(path()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  it("keeps drawing a veiled target's arrow without a post snapshot", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    const resting = path();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(42); });
      expect(path()).toBe(resting);
    } finally {
      act(() => release?.());
    }
  });

  it.each([undefined, true])("draws the arrow for a target whose engine current flag is %s", (current) => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    setGameStoreForTest({ gameState: bearsSnapshot(3, current) });
    render(<CommittedArcs />);
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();
  });

  it("suppresses the arrow while its stack source is veiled and restores it on reveal", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    const resting = path();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      expect(path()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
    expect(path()).toBe(resting);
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
      act(() => { vi.advanceTimersByTime(400); });
      const hold = document.querySelector<HTMLElement>('[data-pending-cast-hold="7"]');
      expect(hold).not.toBeNull();
      expect(hold!.style.visibility).toBe("hidden");
      expect(path()).toBeUndefined();

      // Landing releases the flight's veil (the hold keeps the scope, so no
      // veil store change) and hides the flight, revealing the hold.
      act(() => {
        releaseFlight?.();
        releaseFlight = undefined;
        setFlying?.(new Set());
      });
      act(() => { vi.advanceTimersByTime(400); });
      expect(path()).toBeTruthy();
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
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      expect(path()).toBeUndefined();
      // Lightning Bolt's row veil is latched as the panel leaves for Grizzly Bears.
      view.rerender(arcs(true));
      act(() => release?.());
      expect(path()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
  });

  it("keeps the arrow visible for a stack-exempt veil", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    const resting = path();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7, "except-Stack"); });
      expect(path()).toBe(resting);
    } finally {
      act(() => release?.());
    }
  });

  it("anchors the arrow on a drawn pending-cast hold while its veil replaces the entry", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

    const hold = anchor("data-pending-cast-hold", "7", 320);
    let release: (() => void) | undefined;
    let flight: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      act(() => { vi.advanceTimersByTime(400); });
      // Source endpoint is the held copy's centre (325, 105), not the veiled entry's.
      expect(path()).toMatch(/^M 325 105 /);

      // A real flight hides the held copy; its veil still hides the arrow.
      hold.style.visibility = "hidden";
      act(() => { flight = holdFlightVeil(7, "except-Stack"); });
      expect(path()).toBeUndefined();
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
    for (let frame = 0; frame < frames; frame++) {
      act(() => { vi.advanceTimersToNextFrame(); });
      x += step;
    }
    act(() => { vi.advanceTimersByTime(400); });
    const settled = path();

    cleanup();
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });

    const endX = (d: string | null | undefined) => Number(d?.trim().split(/[\s,]+/).at(-2));
    expect(settled).toBeTruthy();
    expect(endX(settled)).toBeCloseTo(endX(path()), 0);
  });

  it.each([[false, true], [true, false]])(
    "with the panel leaving = %s, follows a target that moves to a pile = %s",
    (leaving, follows) => {
      anchor("data-stack-entry", "7", 500);
      const permanent = anchor("data-object-id", "42", 100);
      const view = render(arcs(false));
      act(() => { vi.advanceTimersByTime(400); });
      const resting = path();
      expect(resting).toBeTruthy();
      const centre = (el: HTMLElement) => {
        const rect = el.getBoundingClientRect();
        return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
      };
      const endPoint = (d: string) => {
        const parts = d.trim().split(/[\s,]+/);
        return { x: Number(parts.at(-2)), y: Number(parts.at(-1)) };
      };
      const permanentCentre = centre(permanent);

      view.rerender(arcs(leaving));
      // The permanent unmounts and the graveyard pile now answers for the object.
      permanent.remove();
      const pile = anchor("data-grouped-ids", "42", 900);
      fireEvent.scroll(window);
      act(() => { vi.advanceTimersByTime(400); });

      const current = path();
      expect(current).toBeTruthy();
      expect(current !== resting).toBe(follows);
      const targetCentre = follows ? centre(pile) : permanentCentre;
      const end = endPoint(current!);
      expect(Math.abs(end.x - targetCentre.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(end.y - targetCentre.y)).toBeLessThanOrEqual(1);
    },
  );
});

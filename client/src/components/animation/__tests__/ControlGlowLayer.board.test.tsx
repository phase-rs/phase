import { act, cleanup, render, within } from "@testing-library/react";
import { createPortal } from "react-dom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineAdapter, type GameEvent, type LocalMutationResult } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import {
  bindLocalGame, claimLocalInstallation, publishLocalMutation, requestLocalForwardRecovery, submitLocalMutation, useGameStore,
} from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory, type GameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../../board/BattlefieldRow.tsx";
import { ControlGlowLayer } from "../ControlGlowLayer.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
// Keep the real rows, but leave shared layout projection to the browser spec.
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<Record<string, unknown>>(), useReducedMotion: () => true,
}));

const bear = (id: number, owner = 0) => gameObjectFactory.creature().onBattlefield()
  .withId(id).ownedBy(owner).named("Grizzly Bears").withCost(["Green"], 1).colored("Green")
  .params({ card_types: { subtypes: ["Bear"] }, incarnation: 1 });
const board = (...objects: GameObjectFactory[]) => gameStateFactory.withPlayers(0, 1, 2)
  .withObjects(...objects.map((object) => object.build())).onTurn(12).activePlayer(1).priority(1);
const change = (id = 1, from = 0, to = 1): GameEvent => ({
  type: "ControllerChanged", data: { object_id: id, old_controller: from, new_controller: to },
});
const treason = gameObjectFactory.sorcery().withId(20).ownedBy(1).named("Act of Treason").withCost(["Red"], 2).colored("Red");
const stack = buildStackEntry({
  id: 20, source_id: 20, controller: 1,
  kind: { type: "Spell", data: { card_id: 20, ability: { targets: [{ Object: 1 }] } } },
});
const beforeTreason = board(bear(1), treason.params({ zone: "Stack", incarnation: 1 })).withStack(stack).priority(0).build();
const afterTreason = board(bear(1).controlledBy(1).params({ keywords: ["Haste"] }), treason.inGraveyard().params({ incarnation: 2 })).build();
const treasonEvents: GameEvent[] = [change(), { type: "ZoneChanged", data: { object_id: 20, from: "Stack", to: "Graveyard" } }];

type BoardOptions = { seats?: number[]; revision?: number; destination?: "clipped" | "drawer" | "veiled" };

function Board({ seats = [0, 1, 2], revision = 0, destination }: BoardOptions) {
  const state = useGameStore((s) => s.gameState);
  return <>{state && seats.map((seat) => {
    const view = buildPlayerBattlefieldView(state, seat, false);
    const row = <BattlefieldRow groups={view.creatures} rowType="creatures" />;
    return <div key={`${seat}:${revision}`} data-play-surface={seat}
      data-seat-rows-scroller={seat === 1 && destination === "clipped" ? "" : undefined}>
      {seat === 1 && destination === "veiled" ? <div style={{ visibility: "hidden" }}>{row}</div> : row}
      {seat === 1 && destination === "drawer" && createPortal(<div data-battlefield-drawer="left">{row}</div>, document.body)}
    </div>;
  })}</>;
}

const tile = (id = 1) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const glows = () => [...document.querySelectorAll<HTMLElement>(".control-reported-glow")];

function show(state = beforeTreason, options?: BoardOptions) {
  act(() => { useGameStore.setState({ gameState: state, waitingFor: state.waiting_for }); });
  return render(<><Board {...options} /><ControlGlowLayer /></>);
}

function commit(state = afterTreason, events = treasonEvents, presented = true) {
  act(() => {
    expect(useGameStore.getState().commitEngineSnapshot({ state, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() }, {
      events, presentedEvents: presented ? events : undefined,
    })).toBe(true);
  });
}

function expectSeat(seat: number, id = 1) {
  expect(tile(id).closest("[data-play-surface]")).toHaveAttribute("data-play-surface", String(seat));
}

type GlowAnimation = { duration: number; stop: () => void; finish: (() => void) | null };
const animations: GlowAnimation[] = [];
const animateDescriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
const motion = new EventTarget();
let reduced = false;
let hidden = false;

beforeEach(() => {
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, pacingMultipliers: { effects: 1, banners: 1, combat: 1 },
    battlefieldCardDisplay: "full_card", showOwnerPrintings: false, showKeywordStrip: false });
  reduced = hidden = false;
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    get matches() { return query === "(prefers-reduced-motion: reduce)" && reduced; },
    media: query,
    addEventListener: motion.addEventListener.bind(motion),
    removeEventListener: motion.removeEventListener.bind(motion),
  } as unknown as MediaQueryList));
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches("[data-permanent-card]") ? 100 : 0;
  });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 100, 100, 140));
  animations.length = 0;
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement, _frames: Keyframe[], options: KeyframeAnimationOptions) {
      const record: GlowAnimation = { duration: Number(options.duration), stop: vi.fn(), finish: null };
      if (this.matches(".control-reported-glow")) animations.push(record);
      return { cancel: record.stop, get onfinish() { return record.finish; }, set onfinish(fn) { record.finish = fn; } };
    },
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  if (animateDescriptor) Object.defineProperty(HTMLElement.prototype, "animate", animateDescriptor);
  else Reflect.deleteProperty(HTMLElement.prototype, "animate");
  vi.restoreAllMocks();
});

it.each([true, false])("only glows for the local Act of Treason delivery if presented (%s)", async (present) => {
  const position = mockLocalPosition(beforeTreason);
  const next = { state: afterTreason, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult(), localPosition: { ...position, position: "resolved-treason" } };
  const mutateLocal: NonNullable<EngineAdapter["mutateLocal"]> = async (_, admission) => {
    const receipt: LocalMutationResult = {
      kind: "completed", before: position, after: next.localPosition,
      outcome: { status: "applied", result: { events: treasonEvents } },
      pair: present ? { kind: "read", snapshot: next } : { kind: "failed", message: "Pair read failed" },
    };
    admission.posted();
    admission.settled(receipt);
    return receipt;
  };
  const adapter = buildEngineAdapterMock(beforeTreason, { mutateLocal, getSnapshot: async () => next });
  show();
  claimLocalInstallation(adapter);
  act(() => { useGameStore.setState({ adapter, gameMode: "local", localPosition: position }); });
  const binding = bindLocalGame(adapter, position)!;
  const receipt = await submitLocalMutation(binding, { kind: "action", actor: 0, action: { type: "PassPriority" } });
  if (receipt.kind !== "completed") throw new Error("Act of Treason receipt was refused");
  expectSeat(0);
  expect(glows()).toHaveLength(0);

  if (present) {
    act(() => { expect(publishLocalMutation(binding, receipt, next, undefined, true)).toBe(true); });
  } else {
    await act(() => requestLocalForwardRecovery(binding, position, (error) => { throw error; }, true));
  }
  expectSeat(1);
  expect(useGameStore.getState().eventHistory).toContain(treasonEvents[0]);
  expect(glows()).toHaveLength(present ? 1 : 0);
  if (present) expect(glows()[0]).toHaveStyle({ color: SEAT_COLORS[1] });
});

it("does not queue a beat for the control report", () => {
  expect(normalizeEvents([change()])).toEqual([]);
});

it.each(["reduced motion", "zero speed", "zero effects pace", "hidden tab"])("does not glow with %s or replay on return", (mode) => {
  show();
  reduced = mode === "reduced motion";
  hidden = mode === "hidden tab";
  if (mode === "zero speed") usePreferencesStore.getState().setAnimationSpeedMultiplier(0);
  if (mode === "zero effects pace") usePreferencesStore.getState().setPacingMultiplier("effects", 0);
  commit();
  expectSeat(1);
  expect(glows()).toHaveLength(0);

  reduced = hidden = false;
  act(() => {
    usePreferencesStore.getState().setAnimationSpeedMultiplier(1);
    usePreferencesStore.getState().setPacingMultiplier("effects", 1);
    motion.dispatchEvent(new Event("change"));
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(glows()).toHaveLength(0);
});

it("does not play a hidden receipt if the tab returns before the board paints", () => {
  show();
  act(() => {
    hidden = true;
    useGameStore.getState().commitEngineSnapshot({ state: afterTreason, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() },
      { events: treasonEvents, presentedEvents: treasonEvents });
    hidden = false;
  });
  expectSeat(1);
  expect(glows()).toHaveLength(0);
});

it.each(["tab hides", "reduced motion turns on", "speed goes to zero", "effects pace goes to zero"])("clears a live glow when %s", (mode) => {
  show();
  commit();
  expect(glows()).toHaveLength(1);
  if (mode === "tab hides") {
    hidden = true;
    document.dispatchEvent(new Event("visibilitychange"));
  } else if (mode === "reduced motion turns on") {
    reduced = true;
    motion.dispatchEvent(new Event("change"));
  } else if (mode === "speed goes to zero") {
    act(() => usePreferencesStore.getState().setAnimationSpeedMultiplier(0));
  } else {
    act(() => usePreferencesStore.getState().setPacingMultiplier("effects", 0));
  }
  expect(glows()).toHaveLength(0);
});

it("uses both motion multipliers and removes the glow when the fade ends", () => {
  usePreferencesStore.getState().setAnimationSpeedMultiplier(2);
  usePreferencesStore.getState().setPacingMultiplier("effects", 0.75);
  show();
  commit();
  expect(animations[0]?.duration).toBe(675);
  expect(glows()[0]?.parentElement).toBe(tile());
  act(() => animations[0].finish?.());
  expect(glows()).toHaveLength(0);
});

it("does not glow when the destination seat is not drawn (and does not replay when it opens)", () => {
  const view = show(beforeTreason, { seats: [0, 2] });
  expectSeat(0);
  commit();
  expect(tile()).toBeNull();
  expect(animations).toHaveLength(0);
  expect(useGameStore.getState().presentedEvents?.has(treasonEvents[0])).toBe(true);
  // Remount the layer as well as drawing the seat, with the same receipt still in the store.
  view.rerender(<><Board /><ControlGlowLayer key="reopened" /></>);
  expectSeat(1);
  expect(glows()).toHaveLength(0);
});

it("glows on the destination even when the old seat was not drawn", () => {
  show(beforeTreason, { seats: [1, 2] });
  expect(tile()).toBeNull();
  commit();
  expectSeat(1);
  expect(glows()[0]?.parentElement).toBe(tile());
});

it("does not pulse a destination tile entirely below the viewport", () => {
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (this: HTMLElement) {
    const y = this.closest('[data-play-surface="1"]') ? window.innerHeight + 1 : 100;
    return new DOMRect(100, y, 100, 140);
  });
  show();
  commit();
  expectSeat(1);
  expect(glows()).toHaveLength(0);
});

it("does not glow if a scrollport clips a destination that is inside the viewport", () => {
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (this: HTMLElement) {
    return this.hasAttribute("data-seat-rows-scroller")
      ? new DOMRect(100, 0, 100, 50) : new DOMRect(100, 100, 100, 140);
  });
  show(beforeTreason, { destination: "clipped" });
  commit();
  expectSeat(1);
  expect(tile().getBoundingClientRect().bottom).toBeLessThan(window.innerHeight);
  expect(glows()).toHaveLength(0);
});

it("does not glow behind an open battlefield drawer or on its copy of the Bears", () => {
  show(beforeTreason, { destination: "drawer" });
  commit();
  expectSeat(1);
  expect(document.querySelector('[data-battlefield-drawer] [data-permanent-card="1"]')).not.toBeNull();
  expect(glows()).toHaveLength(0);
});

it("does not glow on the equipment that Stolen Uniform attaches to the new controller's Bears", () => {
  const sword = gameObjectFactory.artifact().onBattlefield().withId(2).named("Bonesplitter")
    .params({ incarnation: 1, card_types: { subtypes: ["Equipment"] } });
  const host = bear(1, 1);
  show(board(host, sword).build());
  commit(board(host.params({ attachments: [2] }), sword.controlledBy(1).params({ attached_to: { type: "Object", data: 1 } })).build(), [change(2)]);
  expectSeat(1, 2);
  expect(tile()).toContainElement(tile(2));
  expect(glows()).toHaveLength(0);
});

it("does not pulse a veiled destination tile", () => {
  show(beforeTreason, { destination: "veiled" });
  commit();
  expectSeat(1);
  expect(getComputedStyle(tile()).visibility).toBe("hidden");
  expect(glows()).toHaveLength(0);
});

it("does not carry the glow to a rebuilt tile", () => {
  const view = show();
  commit();
  const old = tile();
  expect(old).toContainElement(glows()[0]);
  view.rerender(<><Board revision={1} /><ControlGlowLayer /></>);
  expect(tile()).not.toBe(old);
  expectSeat(1);
  commit(afterTreason, [{ type: "PriorityPassed", data: { player_id: 1 } }]);
  expect(animations[0].stop).toHaveBeenCalledOnce();
  expect(old.querySelector(".control-reported-glow")).toBeNull();
  expect(glows()).toHaveLength(0);
});

it("clears when Goblin Bombardment sacrifices the stolen Bears", () => {
  show();
  commit();
  expect(glows()).toHaveLength(1);
  commit(board(bear(1).inGraveyard().params({ incarnation: 2 })).build(), [
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Graveyard" } },
  ]);
  expect(tile()).toBeNull();
  expect(animations[0].stop).toHaveBeenCalledOnce();
});

it("does not glow when the stolen Bears die as soon as they lose Glorious Anthem's bonus", () => {
  const anthem = gameObjectFactory.enchantment().onBattlefield().withId(3).named("Glorious Anthem");
  const damagedBears = bear(1).params({ damage_marked: 2, toughness: 3 });
  show(board(damagedBears, anthem).build());
  expectSeat(0);
  commit(board(bear(1).inGraveyard().params({ incarnation: 2 }), anthem, treason.inGraveyard()).build(), [
    ...treasonEvents,
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Graveyard" } },
  ]);
  expect(useGameStore.getState().presentedEvents?.has(treasonEvents[0])).toBe(true);
  expect(tile()).toBeNull();
  expect(animations).toHaveLength(0);
});

it("does not glow on a Flicker of Fate return to the owner's side", () => {
  show(afterTreason);
  expectSeat(1);
  commit(board(bear(1).params({ incarnation: 3 })).build(), [
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Exile" } },
    { type: "ZoneChanged", data: { object_id: 1, from: "Exile", to: "Battlefield" } },
  ]);
  expectSeat(0);
  expect(glows()).toHaveLength(0);
});

it("clears when Thassa's end-step trigger returns the stolen Bears under her controller", () => {
  const thassa = gameObjectFactory.enchantment().legendary().onBattlefield().withId(3).ownedBy(1)
    .named("Thassa, Deep-Dwelling").withCost(["Blue"], 3);
  const stolen = bear(1).controlledBy(1).params({ keywords: ["Haste"] });
  const resolvedSpell = treason.inGraveyard().params({ incarnation: 2 });
  show(board(bear(1), thassa, treason.params({ zone: "Stack", incarnation: 1 })).withStack(stack).build());
  commit(board(stolen, thassa, resolvedSpell).build());
  expect(glows()).toHaveLength(1);
  // "… then return that card to the battlefield under your control."
  commit(board(bear(1).controlledBy(1).params({ incarnation: 3 }), thassa, resolvedSpell).inPhase("End").build(), [
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Exile" } },
    { type: "ZoneChanged", data: { object_id: 1, from: "Exile", to: "Battlefield" } },
  ]);
  expectSeat(1);
  expect(animations[0].stop).toHaveBeenCalledOnce();
  expect(glows()).toHaveLength(0);
});

it("keeps the existing glow across an unrelated priority pass", () => {
  show();
  commit();
  const glow = glows()[0];
  expect(glow.parentElement).toBe(tile());
  commit({ ...afterTreason, priority_player: 2, waiting_for: { type: "Priority", data: { player: 2 } } },
    [{ type: "PriorityPassed", data: { player_id: 1 } }]);
  expect(glows()).toEqual([glow]);
});

it("gives each of Blatant Thievery's distinct cards its own glow", () => {
  const elf = gameObjectFactory.creature(1, 1).onBattlefield().withId(2).ownedBy(2).named("Llanowar Elves").withCost(["Green"]).colored("Green");
  show(board(bear(1), elf).build());
  commit(board(bear(1).controlledBy(1), elf.controlledBy(1)).build(), [change(), change(2, 2)]);
  expect(glows().map((glow) => glow.parentElement)).toEqual(expect.arrayContaining([tile(), tile(2)]));
  expect(glows()).toHaveLength(2);
});

it.each([true, false])("retires the theft glow when Act of Treason expires (return presented: %s)", (presented) => {
  show();
  commit();
  const theft = glows()[0];
  expect(theft).toHaveStyle({ color: SEAT_COLORS[1] });
  commit(board(bear(1)).inPhase("Cleanup").build(), [change(1, 1, 0)], presented);
  expect(animations[0].stop).toHaveBeenCalledOnce();
  expectSeat(0);
  expect(glows()).toHaveLength(presented ? 1 : 0);
  if (presented) {
    expect(glows()[0]).toHaveStyle({ color: SEAT_COLORS[0] });
    expect(glows()[0].parentElement).toBe(tile());
  }
});

it.each([
  ["undo begins", () => useGameStore.setState({ pendingUndoId: 1 })],
  ["takeback is approved", () => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }))],
  ["session changes", () => useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 }))],
] as const)("clears when %s, even with the old board still drawn", (_case, interrupt) => {
  show();
  commit();
  expect(glows()).toHaveLength(1);
  act(interrupt);
  expectSeat(1);
  expect(glows()).toHaveLength(0);
});

it("glows on a face-down Bears that Ixidron turned over without drawing its face", () => {
  // The engine publishes no live name or printed face for a face-down tile.
  const turned = bear(1).named("").colored().params({ face_down: true, face_down_cause: "TurnedFaceDown", card_types: { subtypes: [] } });
  show(board(turned).build());
  commit(board(turned.controlledBy(1).params({ keywords: ["Haste"] })).build(), treasonEvents);
  expectSeat(1);
  expect(within(tile()).getByRole("img", { name: /card back/i })).toBeInTheDocument();
  expect(glows()).toHaveLength(1);
  expect(glows()[0].parentElement).toBe(tile());
  expect(glows()[0]).toBeEmptyDOMElement();
  expect(glows()[0]).toHaveAttribute("aria-hidden", "true");
});

it.each([1, 4])("does not light a stagger or collapsed pile when Blatant Thievery adds one Bear to %i", (count) => {
  const stayers = Array.from({ length: count }, (_, index) => bear(index + 2, 1));
  show(board(bear(1), ...stayers).build());
  commit(board(bear(1).controlledBy(1), ...stayers).build(), [change()]);
  expectSeat(1);
  if (count === 1) expect(tile().closest("[data-staggered-group]")).toContainElement(tile(2));
  else expect(tile()).toHaveAttribute("data-grouped-ids");
  expect(glows()).toHaveLength(0);
});

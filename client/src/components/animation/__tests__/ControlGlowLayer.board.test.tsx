import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { createPortal } from "react-dom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineAdapter, type GameEvent, type LocalMutationResult } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import type * as CardImageHooks from "../../../hooks/useCardImage.ts";
import { SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import {
  bindLocalGame, claimLocalInstallation, publishLocalMutation, requestLocalForwardRecovery, submitLocalMutation, useGameStore,
} from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory, type GameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildCommanderFormatConfig, buildLegalActionsResult, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../../board/BattlefieldRow.tsx";
import { BattlefieldZoneOverflow } from "../../board/BattlefieldZoneOverflow.tsx";
import { ControlGlowLayer } from "../ControlGlowLayer.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
// Keep the real rows, but leave shared layout projection to the browser spec.
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<Record<string, unknown>>(), useReducedMotion: () => true,
}));

const bearFace = "/grizzly-bears-fixture.png";
vi.mock("../../../hooks/useCardImage.ts", async (importOriginal) => ({
  ...await importOriginal<typeof CardImageHooks>(),
  useCardImage: (name: string) => ({ src: name === "Grizzly Bears" ? bearFace : null, isLoading: false }),
}));

const bear = (id: number, owner = 0) => gameObjectFactory.creature().onBattlefield()
  .withId(id).ownedBy(owner).named("Grizzly Bears").withCost(["Green"], 1).colored("Green")
  .params({ card_types: { subtypes: ["Bear"] }, incarnation: 1 });
const commanders = [
  gameObjectFactory.commander().creature(3, 4).withId(90).named("Karador, Ghost Chieftain").withCost(["White", "Black", "Green"], 5),
  gameObjectFactory.commander().creature(5, 5).withId(91).ownedBy(1).named("Kenrith, the Returned King").withCost(["White"], 4),
  gameObjectFactory.commander().creature(2, 2).withId(92).ownedBy(2).named("Talrand, Sky Summoner").withCost(["Blue", "Blue"], 2),
];
const format = buildCommanderFormatConfig({ max_players: 6, sideboard_policy: { type: "Forbidden" } });
// Public projection of the relevant cards; unknown deck contents are not used by the board.
const board = (...cards: GameObjectFactory[]) => {
  const objects = [...cards, ...commanders].map((card) => card.build());
  return gameStateFactory.withPlayers(...[0, 1, 2].map((id) => ({
    id, life: 40, graveyard: objects.filter((card) => card.zone === "Graveyard" && card.owner === id).map((card) => card.id),
    hand: objects.filter((card) => card.zone === "Hand" && card.owner === id).map((card) => card.id),
  }))).withObjects(...objects).params({ format_config: format, command_zone: [90, 91, 92] })
    .onTurn(12).activePlayer(1).priority(1);
};
const change = (id = 1, from = 0, to = 1): GameEvent => ({
  type: "ControllerChanged", data: { object_id: id, old_controller: from, new_controller: to },
});
const spell = (id: number, controller: number, targets: number[] = [], chosenX?: number) => buildStackEntry({
  id, source_id: id, controller,
  kind: { type: "Spell", data: { card_id: id, ability: {
    targets: targets.map((target) => ({ Object: target })),
    ...(chosenX === undefined ? {} : { chosen_x: chosenX }),
  } } },
});
const treason = gameObjectFactory.sorcery().withId(20).ownedBy(1).named("Act of Treason").withCost(["Red"], 2).colored("Red");
const onStack = (card: GameObjectFactory) => card.params({ zone: "Stack", incarnation: 1, entered_battlefield_turn: null });
const resolved = (card: GameObjectFactory) => card.inGraveyard().params({ incarnation: 2 });
const stolen = bear(1).controlledBy(1).params({ keywords: ["Haste"] });
const treasonStack = (...cards: GameObjectFactory[]) => board(...cards, onStack(treason)).withStack(spell(20, 1, [1]))
  .params({ priority_player: 0 }).priority(0);
const beforeTreason = treasonStack(bear(1)).build();
const afterTreason = board(stolen, resolved(treason)).build();
const zoneChanged = (object_id: number, from: "Stack" | "Battlefield" | "Exile", to: "Battlefield" | "Exile" | "Graveyard"): GameEvent =>
  ({ type: "ZoneChanged", data: { object_id, from, to } });
const treasonEvents = [change(), zoneChanged(20, "Stack", "Graveyard")];

type BoardOptions = { seats?: number[]; revision?: number; destination?: "scrollport" | "drawer" | "veiled" | "held" };

function Board({ seats = [0, 1, 2], revision = 0, destination }: BoardOptions) {
  const state = useGameStore((s) => s.gameState);
  return <>{state && seats.map((seat) => {
    const view = buildPlayerBattlefieldView(state, seat, false);
    const row = <BattlefieldRow groups={view.creatures} rowType="creatures" />;
    return <div key={`${seat}:${revision}`} data-play-surface={seat}
      data-seat-rows-scroller={seat !== 0 && destination === "scrollport" ? "" : undefined}
      data-seat-held={seat === 1 && destination === "held" ? "" : undefined}>
      {seat === 1 && destination === "veiled" ? <div style={{ visibility: "hidden" }}>{row}</div> : row}
      {seat === 1 && destination === "drawer" && createPortal(<div data-battlefield-drawer="left">{row}</div>, document.body)}
    </div>;
  })}</>;
}

const tile = (id = 1) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const glows = () => [...document.querySelectorAll<HTMLElement>(".control-reported-glow")];

function show(state = beforeTreason, options?: BoardOptions) {
  setGameStoreForTest({ gameState: state });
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

type GlowAnimation = { frames: Keyframe[]; duration: number; stop: () => void; finish: (() => void) | null };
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
    value(this: HTMLElement, frames: Keyframe[], options: KeyframeAnimationOptions) {
      const record: GlowAnimation = { frames, duration: Number(options.duration), stop: vi.fn(), finish: null };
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
  expect(animations[0].frames.map(({ opacity }) => opacity)).toEqual([1, 0]);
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

it.each([true, false])("glows only if the destination fits the scrollport (clipped: %s)", (clipped) => {
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (this: HTMLElement) {
    return this.hasAttribute("data-seat-rows-scroller")
      ? new DOMRect(90, 90, 120, 160) : new DOMRect(100, clipped ? 111 : 100, 100, 140);
  });
  show(beforeTreason, { destination: "scrollport" });
  commit();
  expectSeat(1);
  expect(glows()).toHaveLength(clipped ? 0 : 1);
});

it.each(["ancestor scroll", "document scroll", "resize"])("retires a live glow on %s without replaying it", (source) => {
  show(beforeTreason, { destination: "scrollport" });
  commit();
  expect(glows()).toHaveLength(1);

  const target = source === "ancestor scroll" ? tile().closest("[data-seat-rows-scroller]")!
    : source === "document scroll" ? document : window;
  const type = source === "resize" ? "resize" : "scroll";
  target.dispatchEvent(new Event(type, { bubbles: false }));
  expect(animations[0].stop).toHaveBeenCalledOnce();
  expect(glows()).toHaveLength(0);

  target.dispatchEvent(new Event(type, { bubbles: false }));
  expect(animations).toHaveLength(1);
  expect(glows()).toHaveLength(0);
});

it("keeps a live glow when a sibling scrollport scrolls", () => {
  show(beforeTreason, { destination: "scrollport" });
  commit();
  const [glow] = glows();
  expect(glow).toBeInTheDocument();

  const sibling = document.querySelector('[data-play-surface="2"][data-seat-rows-scroller]')!;
  sibling.dispatchEvent(new Event("scroll", { bubbles: false }));
  expect(glows()).toEqual([glow]);
});

it("does not start on a held seat or replay after the trial ends", () => {
  const view = show(beforeTreason, { destination: "held" });
  commit();
  expectSeat(1);
  expect(tile().closest("[data-seat-held]")).not.toBeNull();
  expect(animations).toHaveLength(0);
  view.rerender(<><Board /><ControlGlowLayer /></>);
  expect(glows()).toHaveLength(0);
});

it("does not glow behind an open battlefield drawer or on its copy of the Bears", () => {
  show(beforeTreason, { destination: "drawer" });
  commit();
  expectSeat(1);
  expect(document.querySelector('[data-battlefield-drawer] [data-permanent-card="1"]')).not.toBeNull();
  expect(glows()).toHaveLength(0);
});

it("retires the pulse when a drawer opens and doesn't restart it on close", () => {
  const { collapseLands } = usePreferencesStore.getState();
  usePreferencesStore.setState({ collapseLands: "on" });
  try {
    setGameStoreForTest({ gameState: beforeTreason });
    render(<><Board /><BattlefieldZoneOverflow groups={[]} zone="lands" side="left" /><ControlGlowLayer /></>);
    commit();
    expect(glows()).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: /open lands drawer/i }));
    expect(screen.getByRole("dialog", { name: /lands/i })).toBeInTheDocument();
    expect(animations[0].stop).toHaveBeenCalledOnce();
    expect(glows()).toHaveLength(0);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: /lands/i })).not.toBeInTheDocument();
    expect(animations).toHaveLength(1);
    expect(glows()).toHaveLength(0);
  } finally {
    act(() => usePreferencesStore.setState({ collapseLands }));
  }
});

it("does not glow on the equipment that Stolen Uniform attaches to the new controller's Bears", () => {
  const sword = gameObjectFactory.artifact().onBattlefield().withId(2).named("Bonesplitter").withCost([], 1)
    .params({ incarnation: 1, card_types: { subtypes: ["Equipment"] } });
  const uniform = gameObjectFactory.instant().withId(21).ownedBy(1).named("Stolen Uniform").withCost(["Blue"]).colored("Blue");
  const host = bear(1, 1);
  show(board(host, sword, onStack(uniform)).withStack(spell(21, 1, [1, 2])).build());
  commit(board(host.params({ power: 4, attachments: [2] }),
    sword.controlledBy(1).params({ attached_to: { type: "Object", data: 1 } }), resolved(uniform)).build(),
  [change(2), zoneChanged(21, "Stack", "Graveyard")]);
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

it("clears when Goblin Bombardment sacrifices the stolen Bears to pay for its ability", () => {
  const bombardment = gameObjectFactory.enchantment().withId(3).ownedBy(1).named("Goblin Bombardment").withCost(["Red"], 1).colored("Red");
  show(treasonStack(bear(1), bombardment).build());
  commit(board(stolen, bombardment, resolved(treason)).build());
  expect(glows()).toHaveLength(1);
  const activation = buildStackEntry({
    id: 93, source_id: 3, controller: 1,
    kind: { type: "ActivatedAbility", data: { source_id: 3, ability: { targets: [{ Player: 0 }] } } },
  });
  commit(board(bear(1).inGraveyard().params({ incarnation: 2 }), bombardment, resolved(treason))
    .withStack(activation).params({ next_object_id: 94 }).build(), [zoneChanged(1, "Battlefield", "Graveyard")]);
  expect(tile()).toBeNull();
  expect(animations[0].stop).toHaveBeenCalledOnce();
});

it("does not glow when Shock damage becomes lethal after losing Glorious Anthem's +1/+1", () => {
  const anthem = gameObjectFactory.enchantment().withId(3).named("Glorious Anthem").withCost(["White", "White"], 1).colored("White");
  const shock = gameObjectFactory.instant().withId(21).ownedBy(1).named("Shock").withCost(["Red"]).colored("Red");
  const damagedBears = bear(1).params({ damage_marked: 2, power: 3, toughness: 3 });
  show(treasonStack(damagedBears, anthem, resolved(shock)).build());
  expectSeat(0);
  commit(board(bear(1).inGraveyard().params({ incarnation: 2 }), anthem, resolved(shock), resolved(treason)).build(), [
    ...treasonEvents, zoneChanged(1, "Battlefield", "Graveyard"),
  ]);
  expect(useGameStore.getState().presentedEvents?.has(treasonEvents[0])).toBe(true);
  expect(tile()).toBeNull();
  expect(animations).toHaveLength(0);
});

it("clears when Thassa's end-step trigger returns the stolen Bears under her controller", () => {
  const thassa = gameObjectFactory.enchantment().legendary().onBattlefield().withId(3).ownedBy(1)
    .named("Thassa, Deep-Dwelling").withCost(["Blue"], 3).colored("Blue")
    .params({ devotion: 1, power: 6, toughness: 5, base_power: 6, base_toughness: 5 });
  show(treasonStack(bear(1), thassa).build());
  commit(board(stolen, thassa, resolved(treason)).build());
  expect(glows()).toHaveLength(1);
  // "… then return that card to the battlefield under your control."
  commit(board(bear(1).controlledBy(1).params({ incarnation: 3, entered_battlefield_turn: 12, has_summoning_sickness: true }),
    thassa, resolved(treason)).inPhase("End").build(),
  [zoneChanged(1, "Battlefield", "Exile"), zoneChanged(1, "Exile", "Battlefield")]);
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

it("glows once per permanent taken by Blatant Thievery", () => {
  const thievery = gameObjectFactory.sorcery().withId(21).ownedBy(1).named("Blatant Thievery")
    .withCost(["Blue", "Blue", "Blue"], 4).colored("Blue");
  const looter = gameObjectFactory.creature(1, 1).withId(2).ownedBy(2).named("Merfolk Looter").withCost(["Blue"], 1).colored("Blue")
    .params({ incarnation: 1, card_types: { subtypes: ["Merfolk", "Rogue"] } });
  show(board(bear(1), looter, onStack(thievery)).withStack(spell(21, 1, [1, 2])).build());
  commit(board(bear(1).controlledBy(1).params({ has_summoning_sickness: true }),
    looter.controlledBy(1).params({ has_summoning_sickness: true }), resolved(thievery)).build(),
  [change(), change(2, 2), zoneChanged(21, "Stack", "Graveyard")]);
  expect(glows().map((glow) => glow.parentElement)).toEqual(expect.arrayContaining([tile(), tile(2)]));
  expect(glows()).toHaveLength(2);
});

it.each([1, 4])("does not light a Rat Colony taken by Dominate into a group with %i other Rats", (count) => {
  const dominate = gameObjectFactory.instant().withId(21).ownedBy(1).named("Dominate").withCost(["X", "Blue", "Blue"], 1).colored("Blue");
  const rat = gameObjectFactory.creature(2, 1).named("Rat Colony").withCost(["Black"], 1).colored("Black")
    .params({ incarnation: 1, card_types: { subtypes: ["Rat"] } });
  const taken = rat.withId(1);
  // Rat Colony allows any number in a deck. P1's Rats all entered this turn.
  const stayers = Array.from({ length: count }, (_, index) => rat.withId(index + 2).ownedBy(1)
    .params({ has_summoning_sickness: true, entered_battlefield_turn: 12, power: count + 1 }));
  show(board(taken, ...stayers, onStack(dominate)).withStack(spell(21, 1, [1], 2)).build());
  commit(board(taken.controlledBy(1).params({ has_summoning_sickness: true, power: count + 2 }),
    ...stayers.map((card) => card.params({ power: count + 2 })), resolved(dominate)).build(),
  [change(), zoneChanged(21, "Stack", "Graveyard")]);
  expectSeat(1);
  if (count === 1) expect(tile().closest("[data-staggered-group]")).toContainElement(tile(2));
  else expect(tile()).toHaveAttribute("data-permanent-count-anchor", "pile");
  expect(glows()).toHaveLength(0);
});

it.each([false, true])("replaces the live glow on Homeward Path only for the same permanent (blink: %s)", (blink) => {
  const path = gameObjectFactory.land().withId(5).named("Homeward Path");
  const flicker = gameObjectFactory.instant().withId(21).named("Flicker of Fate").withCost(["White"], 1).colored("White");
  const reins = gameObjectFactory.instant().withId(22).ownedBy(2).named("Reins of Power").withCost(["Blue", "Blue"], 2).colored("Blue");
  const intervening = [flicker, reins];
  const hand = blink ? intervening.map((card) => card.inHand().params({ incarnation: 1 })) : [];
  const exchange = buildStackEntry({
    id: 22, source_id: 22, controller: 2,
    kind: { type: "Spell", data: { card_id: 22, ability: { targets: [{ Player: 0 }] } } },
  });
  const reclaim = buildStackEntry({
    id: 93, source_id: 5, controller: 0,
    kind: { type: "ActivatedAbility", data: { source_id: 5, ability: { targets: [] } } },
  });
  show(treasonStack(bear(1), path, ...hand).build());
  commit(board(stolen, path, resolved(treason), ...hand).build());
  const oldGlow = glows()[0];
  expect(oldGlow).toHaveStyle({ color: SEAT_COLORS[1] });

  // Path returns the Bears to P0, Flicker blinks them, then Reins takes P0's current creatures.
  const stackCards = blink ? intervening.map((card) => onStack(card).params({ incarnation: 2 })) : [];
  commit(board(stolen, path.tapped(), resolved(treason), ...stackCards)
    .withStack(...(blink ? [exchange, spell(21, 0, [1]), reclaim] : [reclaim])).params({ next_object_id: 94 }).build(), []);
  expect(glows()).toEqual([oldGlow]);
  const graveyard = blink ? intervening.map((card) => resolved(card).params({ incarnation: 3 })) : [];
  const destination = blink ? 2 : 0;
  commit(board(bear(1).controlledBy(destination).params({
    incarnation: blink ? 3 : 1, entered_battlefield_turn: blink ? 12 : 1, has_summoning_sickness: false, keywords: ["Haste"],
  }), path.tapped(), resolved(treason), ...graveyard).params({ next_object_id: 94 }).build(), [
    change(1, 1, 0),
    ...(blink ? [
      zoneChanged(1, "Battlefield", "Exile"), zoneChanged(1, "Exile", "Battlefield"), zoneChanged(21, "Stack", "Graveyard"),
      change(1, 0, 2), zoneChanged(22, "Stack", "Graveyard"),
    ] : []),
  ]);
  expectSeat(destination);
  expect(animations[0].stop).toHaveBeenCalledOnce();
  expect(oldGlow).not.toBeInTheDocument();
  expect(glows()).toHaveLength(blink ? 0 : 1);
  if (!blink) {
    expect(glows()[0].parentElement).toBe(tile());
    expect(glows()[0]).toHaveStyle({ color: SEAT_COLORS[0] });
  }
});

it.each([
  ["ordered", [change(), change(1, 1, 2)], true],
  ["missing first", [change(1, 1, 2)], false],
  ["missing last", [change()], false],
  ["wrong order", [change(1, 1, 2), change()], false],
  ["wrong card", [change(2), change(1, 1, 2)], false],
  ["wrong controller", [change(), change(1, 0, 2)], false],
  ["restart after mismatch", [change(1, 1, 2), change(), change(1, 1, 2)], false],
] as const)("glows once only for a complete chain of Dominate resolutions (%s)", (_case, reports, expected) => {
  const dominate = (id: number, owner: number) => gameObjectFactory.instant().withId(id).ownedBy(owner)
    .named("Dominate").withCost(["X", "Blue", "Blue"], 1).colored("Blue");
  const first = dominate(21, 1);
  const last = dominate(22, 2);
  // P2's Dominate (X=2) was cast first; P1's response (also X=2) resolves first.
  show(board(bear(1), onStack(first), onStack(last)).withStack(spell(22, 2, [1], 2), spell(21, 1, [1], 2)).build());
  commit(board(bear(1).controlledBy(2), resolved(first), resolved(last)).build(),
    [...reports, zoneChanged(21, "Stack", "Graveyard"), zoneChanged(22, "Stack", "Graveyard")]);
  expectSeat(2);
  expect(glows()).toHaveLength(expected ? 1 : 0);
  if (expected) {
    expect(glows()[0]).toHaveStyle({ color: SEAT_COLORS[2] });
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

it("glows on the card back when Ixidron and Homeward Path resolve in the same publication", async () => {
  const leyline = gameObjectFactory.enchantment().withId(3).ownedBy(1)
    .named("Leyline of Anticipation").withCost(["Blue", "Blue"], 2).colored("Blue");
  const ixidron = gameObjectFactory.creature(0, 0).withId(4).ownedBy(1).named("Ixidron").withCost(["Blue", "Blue"], 3).colored("Blue")
    .params({ card_types: { subtypes: ["Illusion"] } });
  const path = gameObjectFactory.land().withId(5).named("Homeward Path").tapped();
  const reclaim = buildStackEntry({
    id: 93, source_id: 5, controller: 0,
    kind: { type: "ActivatedAbility", data: { source_id: 5, ability: { targets: [] } } },
  });
  // P0 activates the Path after the theft; P1 flashes in Ixidron via Leyline.
  show(board(stolen, path, leyline, onStack(ixidron), resolved(treason)).withStack(reclaim, spell(4, 1))
    .params({ next_object_id: 94 }).build());
  expectSeat(1);
  const face = within(tile()).getByRole("img", { name: "Grizzly Bears" });
  expect(face).toHaveAttribute("src", bearFace);
  await act(async () => { fireEvent.load(face); });
  expect(face.closest("[data-painted-face]")).toBeInTheDocument();
  const turned = bear(1).named("").colored().params({
    face_down: true, face_down_cause: "TurnedFaceDown", card_types: { subtypes: [] },
    mana_cost: { type: "NoCost" }, keywords: ["Haste"],
  });
  commit(board(turned, path, leyline, ixidron.onBattlefield().params({
    power: 1, toughness: 1, incarnation: 2, entered_battlefield_turn: 12, has_summoning_sickness: true,
  }), resolved(treason)).params({ next_object_id: 94 }).build(), [
    { type: "TurnedFaceDown", data: { object_id: 1 } }, zoneChanged(4, "Stack", "Battlefield"), change(1, 1, 0),
  ]);
  expectSeat(0);
  expect(within(tile()).getByRole("img", { name: /card back/i })).toBeInTheDocument();
  const oldFace = /Grizzly Bears|grizzly-bears-fixture\.png/i;
  expect(document.documentElement).not.toHaveTextContent(oldFace);
  // This fixture has no legitimate canvas; a bitmap copy need not expose its source URL.
  expect([...document.querySelectorAll("*")].filter((node) => node.matches("canvas")
    || [...node.attributes].some(({ value }) => oldFace.test(value))
    || oldFace.test(getComputedStyle(node).backgroundImage))).toEqual([]);
  expect(glows()).toHaveLength(1);
  expect(glows()[0].parentElement).toBe(tile());
  expect(glows()[0]).toHaveStyle({ color: SEAT_COLORS[0] });
  expect(glows()[0]).toBeEmptyDOMElement();
  expect(glows()[0]).toHaveAttribute("aria-hidden", "true");
});

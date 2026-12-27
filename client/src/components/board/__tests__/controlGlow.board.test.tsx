import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type GameEvent } from "../../../adapter/types.ts";
import type * as DrawTiming from "../../../animation/cardFlightTiming.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory, type GameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildCommanderFormatConfig, buildLegalActionsResult, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
// These tests don't measure shared layout projection.
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<Record<string, unknown>>(), useReducedMotion: () => true,
}));
const media = vi.hoisted(() => ({ reduced: false, changes: new EventTarget() }));
vi.mock("../../../animation/cardFlightTiming.ts", async (importOriginal) => ({
  ...await importOriginal<typeof DrawTiming>(),
  skipsDrawMotion: () => media.reduced,
  subscribeDrawMotion: (notify: () => void) => {
    media.changes.addEventListener("change", notify);
    return () => media.changes.removeEventListener("change", notify);
  },
}));

const bear = gameObjectFactory.creature(2, 2).onBattlefield().withId(1).named("Grizzly Bears")
  .withCost(["Green"], 1).colored("Green").params({ card_types: { subtypes: ["Bear"] }, incarnation: 1 });
const commanders = [
  gameObjectFactory.commander().creature(3, 4).withId(90).named("Karador, Ghost Chieftain").withCost(["White", "Black", "Green"], 5),
  gameObjectFactory.commander().creature(5, 5).withId(91).ownedBy(1).named("Kenrith, the Returned King").withCost(["White"], 4),
  gameObjectFactory.commander().creature(2, 2).withId(92).ownedBy(2).named("Talrand, Sky Summoner").withCost(["Blue", "Blue"], 2),
];
const board = (...cards: GameObjectFactory[]) => {
  const objects = [...cards, ...commanders].map((card) => card.build());
  return gameStateFactory.withPlayers(...[0, 1, 2].map((id) => ({
    id, life: 40, graveyard: objects.filter((card) => card.zone === "Graveyard" && card.owner === id).map((card) => card.id),
  }))).withObjects(...objects).params({ format_config: buildCommanderFormatConfig(), command_zone: [90, 91, 92] })
    .onTurn(12).activePlayer(1).priority(1);
};
const onStack = (card: GameObjectFactory) => card.params({ zone: "Stack", incarnation: 1, entered_battlefield_turn: null });
const resolved = (card: GameObjectFactory) => card.inGraveyard().params({ incarnation: 2 });
const spell = (id: number, controller: number, chosenX?: number) => buildStackEntry({
  id, source_id: id, controller, kind: { type: "Spell", data: { card_id: id, ability: {
    targets: [{ Object: 1 }], ...(chosenX === undefined ? {} : { chosen_x: chosenX }),
  } } },
});
const treason = gameObjectFactory.sorcery().withId(20).ownedBy(1).named("Act of Treason").withCost(["Red"], 2).colored("Red");
const stolen = bear.controlledBy(1).params({ keywords: ["Haste"] });
const beforeTreason = (...cards: GameObjectFactory[]) => board(bear, onStack(treason), ...cards).withStack(spell(20, 1)).build();
const afterTreason = board(stolen, resolved(treason)).build();
const change = (from = 0, to = 1): GameEvent => ({
  type: "ControllerChanged", data: { object_id: 1, old_controller: from, new_controller: to },
});
const leftStack = (object_id: number): GameEvent => ({ type: "ZoneChanged", data: { object_id, from: "Stack", to: "Graveyard" } });
const events = [change(), leftStack(20)];

function Rows({ revision = 0 }: { revision?: number }) {
  const state = useGameStore((s) => s.gameState);
  return <>{state && [0, 1, 2].map((seat) => <div key={`${seat}:${revision}`} data-seat={seat}>
    <BattlefieldRow groups={buildPlayerBattlefieldView(state, seat, false).creatures} rowType="creatures" />
  </div>)}</>;
}
const tile = () => document.querySelector<HTMLElement>('[data-permanent-card="1"]');
const glow = () => document.querySelector<HTMLSpanElement>(".control-glow");
function show(state = beforeTreason()) {
  setGameStoreForTest({ gameState: state });
  return render(<Rows />);
}
function publish(state = afterTreason, reports = events, present = true) {
  act(() => {
    expect(useGameStore.getState().commitEngineSnapshot({ state, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() }, {
      events: reports, presentedEvents: present ? reports : undefined,
    })).toBe(true);
  });
}

let hidden = false;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["performance", "setTimeout", "clearTimeout"] });
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, pacingMultipliers: { effects: 1, banners: 1, combat: 1 },
    battlefieldCardDisplay: "full_card", showOwnerPrintings: false, showKeywordStrip: false });
  media.reduced = hidden = false;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
});
afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("paints the new seat color on the stolen Bears and keeps it through an unrelated publication", () => {
  show();
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "0");
  expect(glow()).toBeNull();
  publish();
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  const mark = glow();
  expect(mark?.parentElement).toBe(tile());
  expect(mark).toHaveAttribute("data-live-mark");
  expect(mark).toHaveStyle({ color: SEAT_COLORS[1] });
  publish(afterTreason, [{ type: "PriorityPassed", data: { player_id: 1 } }]);
  expect(glow()).toBe(mark);
});

it("does not queue a separate beat for a control report", () => {
  expect(normalizeEvents([change()])).toEqual([]);
});

it.each(["missing report", "history only"] as const)("does not glow for a %s publication", (kind) => {
  show();
  publish(afterTreason, kind === "history only" ? events : [leftStack(20)], kind !== "history only");
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
});

it("does not glow after a blink replaces the stolen permanent before publication", () => {
  const thassa = gameObjectFactory.enchantment().legendary().onBattlefield().withId(3).ownedBy(1)
    .named("Thassa, Deep-Dwelling").withCost(["Blue"], 3).colored("Blue");
  show(beforeTreason(thassa));
  publish(board(bear.controlledBy(1).params({ incarnation: 3, entered_battlefield_turn: 12, has_summoning_sickness: true }),
    thassa, resolved(treason)).inPhase("End").build(), [...events,
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Exile" } },
    { type: "ZoneChanged", data: { object_id: 1, from: "Exile", to: "Battlefield" } },
  ]);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
});

it("does not glow when Act of Treason and Homeward Path leave the controller unchanged", () => {
  const path = gameObjectFactory.land().withId(5).named("Homeward Path");
  show(beforeTreason(path));
  publish(board(bear.params({ keywords: ["Haste"] }), path.tapped(), resolved(treason)).build(), [...events, change(1, 0)]);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "0");
  expect(glow()).toBeNull();
});

const stillModes = ["reduced motion", "zero speed", "zero effects pace", "hidden tab"] as const;
function setStill(mode: (typeof stillModes)[number], enabled: boolean) {
  act(() => {
    switch (mode) {
      case "reduced motion":
        media.reduced = enabled;
        media.changes.dispatchEvent(new Event("change"));
        break;
      case "zero speed":
        usePreferencesStore.getState().setAnimationSpeedMultiplier(enabled ? 0 : 1);
        break;
      case "zero effects pace":
        usePreferencesStore.getState().setPacingMultiplier("effects", enabled ? 0 : 1);
        break;
      case "hidden tab":
        hidden = enabled;
        document.dispatchEvent(new Event("visibilitychange"));
        break;
    }
  });
}

it.each(stillModes)("does not start in %s or replay when motion returns", (mode) => {
  show();
  setStill(mode, true);
  publish();
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
  setStill(mode, false);
  expect(glow()).toBeNull();
});

it.each(stillModes)("clears an active glow in %s", (mode) => {
  show();
  publish();
  expect(glow()?.parentElement).toBe(tile());
  setStill(mode, true);
  expect(glow()).toBeNull();
  setStill(mode, false);
  expect(glow()).toBeNull();
});

it.each(["undo starts", "takeback or rewind commits", "session changes"] as const)("clears the pulse when %s", (trigger) => {
  const view = show();
  publish();
  expect(glow()?.parentElement).toBe(tile());
  act(() => useGameStore.setState((s) => trigger === "undo starts" ? { pendingUndoId: 1 }
    : trigger === "takeback or rewind commits" ? { rewindCount: s.rewindCount + 1 }
    : { gameSessionGeneration: s.gameSessionGeneration + 1 }));
  view.rerender(<Rows revision={1} />);
  expect(tile()).toBeInTheDocument();
  expect(glow()).toBeNull();
});

it("remounts at the elapsed phase and removes the class at the paced deadline", () => {
  const view = show();
  usePreferencesStore.getState().setAnimationSpeedMultiplier(2);
  usePreferencesStore.getState().setPacingMultiplier("effects", 0.75);
  publish();
  const first = tile();
  expect(glow()?.style.animationDuration).toBe("300ms");
  act(() => vi.advanceTimersByTime(100));
  view.rerender(<Rows revision={1} />);
  expect(tile()).not.toBe(first);
  expect(glow()?.parentElement).toBe(tile());
  expect(glow()?.style.animationDelay).toBe("-100ms");
  act(() => vi.advanceTimersByTime(199));
  expect(glow()?.parentElement).toBe(tile());
  act(() => vi.advanceTimersByTime(1));
  expect(glow()).toBeNull();
  view.rerender(<Rows revision={2} />);
  expect(glow()).toBeNull();
});

it.each([1, 4])("does not paint Dominate's Rat Colony in a group with %i other Rats", (count) => {
  const dominate = gameObjectFactory.instant().withId(21).ownedBy(1).named("Dominate").withCost(["X", "Blue", "Blue"], 1).colored("Blue");
  const rat = gameObjectFactory.creature(2, 1).named("Rat Colony").withCost(["Black"], 1).colored("Black")
    .params({ incarnation: 1, card_types: { subtypes: ["Rat"] } });
  const taken = rat.withId(1);
  const stayers = Array.from({ length: count }, (_, i) => rat.withId(i + 2).ownedBy(1)
    .params({ has_summoning_sickness: true, entered_battlefield_turn: 12, power: count + 1 }));
  show(board(taken, ...stayers, onStack(dominate)).withStack(spell(21, 1, 2)).build());
  publish(board(taken.controlledBy(1).params({ has_summoning_sickness: true, power: count + 2 }),
    ...stayers.map((card) => card.params({ power: count + 2 })), resolved(dominate)).build(), [change(), leftStack(21)]);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  if (count === 1) expect(tile()?.closest("[data-staggered-group]")).toBeInTheDocument();
  else expect(tile()).toHaveAttribute("data-permanent-count-anchor", "pile");
  expect(glow()).toBeNull();
});

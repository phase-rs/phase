import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineAdapter, type GameEvent, type GameObject, type GameState, type LocalMutationResult, type ManaColor, type UndoOutcome, type WaitingFor } from "../../../adapter/types.ts";
import type * as DrawTiming from "../../../animation/cardFlightTiming.ts";
import { carryControlGlow } from "../../../animation/controlGlow.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { processRemoteUpdate, undoLastAction } from "../../../game/dispatch.ts";
import type * as Dispatch from "../../../game/dispatch.ts";
import { getSeatColor, SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import { bindLocalGame, claimLocalInstallation, useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory, type GameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildCommanderFormatConfig, buildLegalActionsResult, buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import recorded from "./mutateMerges.json";

vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof Dispatch>(), dispatchAction: vi.fn(),
}));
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
  gameObjectFactory.commander().creature(4, 5).withId(90).named("Tasigur, the Golden Fang").withCost(["Black"], 5),
  gameObjectFactory.commander().creature(5, 5).withId(91).ownedBy(1).named("Kenrith, the Returned King").withCost(["White"], 4),
  gameObjectFactory.commander().creature(2, 2).withId(92).ownedBy(2).named("Talrand, Sky Summoner").withCost(["Blue", "Blue"], 2),
];
const commanderIdentities: ManaColor[][] = [["Blue", "Black", "Green"], ["White", "Blue", "Black", "Red", "Green"], ["Blue"]];
const turn = 13;
const board = (...cards: GameObjectFactory[]) => {
  const objects = [...cards, ...commanders].map((card) => card.build());
  return gameStateFactory.withPlayers(...[0, 1, 2].map((id) => ({
    id, life: 40, turns_taken: id === 1 ? 5 : 4, commander_color_identity: commanderIdentities[id],
    hand: objects.filter((card) => card.zone === "Hand" && card.owner === id).map((card) => card.id),
    graveyard: objects.filter((card) => card.zone === "Graveyard" && card.owner === id).map((card) => card.id),
  }))).withObjects(...objects).params({ seat_order: [1, 2, 0],
    format_config: buildCommanderFormatConfig({ sideboard_policy: { type: "Forbidden" } }), command_zone: [90, 91, 92] })
    .onTurn(turn).activePlayer(1).priority(1);
};
const onStack = (card: GameObjectFactory) => card.params({ zone: "Stack", incarnation: 1, entered_battlefield_turn: null });
const resolved = (card: GameObjectFactory) => card.inGraveyard().params({ incarnation: 2 });
const activate = (id: number, source: number, controller: number) => buildStackEntry({
  id, source_id: source, controller, kind: { type: "ActivatedAbility", data: {
    source_id: source, ability: { targets: [{ Object: 1 }] },
  } },
});
const spell = (id: number, controller: number, chosenX?: number) => buildStackEntry({
  id, source_id: id, controller, kind: { type: "Spell", data: { card_id: id, ability: {
    targets: [{ Object: 1 }], ...(chosenX === undefined ? {} : { chosen_x: chosenX }),
  } } },
});
const treason = gameObjectFactory.sorcery().withId(20).ownedBy(1).named("Act of Treason").withCost(["Red"], 2).colored("Red");
const stolen = bear.controlledBy(1).params({ keywords: ["Haste"] });
const beforeTreason = (...cards: GameObjectFactory[]) => board(bear, onStack(treason), ...cards).withStack(spell(20, 1)).build();
const afterTreason = board(stolen, resolved(treason)).build();
function priorityPass(state: GameState & { priority_passes?: number[] }, player: number) {
  const next = {
    ...state, priority_player: player, waiting_for: { type: "Priority" as const, data: { player } },
    priority_pass_count: state.priority_pass_count + 1,
    priority_passes: [...(state.priority_passes ?? []), state.priority_player],
  };
  publish(next, [{ type: "PriorityPassed", data: { player_id: player } }]);
  return next;
}
const change = (from = 0, to = 1): GameEvent => ({
  type: "ControllerChanged", data: { object_id: 1, old_controller: from, new_controller: to },
});
const leftStack = (object_id: number): GameEvent => ({ type: "ZoneChanged", data: { object_id, from: "Stack", to: "Graveyard" } });
const stackResolved = (object_id: number): GameEvent => ({ type: "StackResolved", data: { object_id, outcome: "Resolved" } });
const events = [change(), leftStack(20), stackResolved(20)];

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
  expect(mark).toHaveStyle({ color: SEAT_COLORS[0] });
  priorityPass(afterTreason, 2);
  expect(glow()).toBe(mark);
});

it("does not queue a separate beat for a control report", () => {
  expect(normalizeEvents([change()])).toEqual([]);
});

it.each([
  { kind: "eventless resync", reports: [], present: true },
  { kind: "history-only publication", reports: events, present: false },
])("does not glow for a $kind", ({ reports, present }) => {
  show();
  publish(afterTreason, reports, present);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
});

it("clears the stolen permanent's glow when a separate blink resolves under the same controller", () => {
  const cloudshift = gameObjectFactory.instant().withId(22).ownedBy(1).named("Cloudshift")
    .withCost(["White"]).colored("White");
  show(beforeTreason(cloudshift.inHand()));
  publish(board(stolen, resolved(treason), cloudshift.inHand()).build());
  const onCloudshift = board(stolen, resolved(treason), onStack(cloudshift).params({ incarnation: 2 }))
    .withStack(spell(22, 1)).build();
  publish(onCloudshift, [{ type: "ZoneChanged", data: { object_id: 22, from: "Hand", to: "Stack" } }]);
  expect(glow()?.parentElement).toBe(tile());
  priorityPass(priorityPass(onCloudshift, 2), 0);
  publish(board(bear.controlledBy(1).params({ incarnation: 3, entered_battlefield_turn: turn, has_summoning_sickness: true }),
    resolved(treason), resolved(cloudshift).params({ incarnation: 3 })).build(), [
    { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Exile" } },
    { type: "ZoneChanged", data: { object_id: 1, from: "Exile", to: "Battlefield" } },
    leftStack(22),
    stackResolved(22),
  ]);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
});

it("restarts the pulse for a second control report on the same attached Equipment tile", () => {
  const bonesplitter = gameObjectFactory.artifact().withId(1).named("Bonesplitter")
    .params({ card_types: { subtypes: ["Equipment"] }, incarnation: 1, attached_to: { type: "Object", data: 2 } });
  const host = bear.withId(2).params({ attachments: [1], power: 4 });
  const memnarch = gameObjectFactory.creature(4, 5).legendary().withId(3).named("Memnarch").withCost([], 7)
    .params({ card_types: { core_types: ["Artifact", "Creature"], subtypes: ["Wizard"] } });
  const permanents = [host, memnarch, memnarch.withId(4).ownedBy(1)];
  const lower = activate(24, 3, 0);
  show(board(bonesplitter, ...permanents).withStack(lower, activate(25, 4, 1)).build());
  const mounted = tile();
  const first = board(bonesplitter.controlledBy(1), ...permanents).withStack(lower).build();
  publish(first, [change(), stackResolved(25)]);
  const firstPulse = glow();
  expect(firstPulse?.parentElement).toBe(mounted);
  expect(firstPulse).toHaveStyle({ color: SEAT_COLORS[0] });
  act(() => vi.advanceTimersByTime(300));
  priorityPass(priorityPass(first, 2), 0);
  publish(board(bonesplitter, ...permanents).build(), [change(1, 0), stackResolved(24)]);
  expect(tile()).toBe(mounted);
  expect(glow()?.parentElement).toBe(mounted);
  expect(glow()).not.toBe(firstPulse);
  expect(glow()).toHaveStyle({ color: SEAT_COLORS[2] });
  act(() => vi.advanceTimersByTime(150));
  expect(glow()?.parentElement).toBe(mounted);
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

it.each(stillModes)("clears an active glow, including its seat picture, in %s", (mode) => {
  const { container } = show();
  publish();
  const mark = glow()!;
  expect(mark.parentElement).toBe(tile());
  act(() => vi.advanceTimersByTime(100));
  const picture = mark.cloneNode(true) as HTMLSpanElement;
  carryControlGlow(mark, picture);
  container.append(picture);
  expect(picture.style.animationDelay).toBe("-100ms");
  setStill(mode, true);
  expect(glow()).toBeNull();
  expect(picture).not.toBeInTheDocument();
  setStill(mode, false);
  expect(glow()).toBeNull();
});

it("clears the pulse as soon as local Undo starts rewinding an unrelated priority pass", async () => {
  show();
  publish();
  const beforePass = priorityPass(priorityPass(afterTreason, 2), 0);
  const restore = Promise.withResolvers<UndoOutcome>();
  const adapter = buildEngineAdapterMock(beforePass, { undoToCheckpoint: vi.fn(() => restore.promise) });
  const passed = {
    ...afterTreason, phase: "BeginCombat" as const,
    combat: {
      attackers: [], blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
      damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  };
  const position = mockLocalPosition(passed);
  setGameStoreForTest({
    gameState: beforePass, gameMode: "local", adapter, localPosition: mockLocalPosition(beforePass),
  });
  // Seat 0 manually passes last, at an empty stack: only this pass gets an Undo checkpoint.
  publish(passed, [{ type: "PhaseChanged", data: { phase: "BeginCombat" } }]);
  setGameStoreForTest({
    gameState: passed, localPosition: position, stateHistory: [{ state: beforePass, scope: position.scope!, undoWindow: position.undoWindow, logSeq: 0 }],
  });
  const mounted = tile();
  expect(glow()?.parentElement).toBe(mounted);

  let undoing!: Promise<void>;
  act(() => { undoing = undoLastAction(); });
  expect(useGameStore.getState().gameState).toBe(passed);
  expect(tile()).toBe(mounted);
  expect(glow()).toBeNull();

  await act(async () => {
    restore.resolve({ status: "restored" });
    await undoing;
  });
  expect(useGameStore.getState().waitingFor).toEqual(beforePass.waiting_for);
  expect(tile()).toBe(mounted);
  expect(glow()).toBeNull();
});

it("does not replay a previous session's pulse after reset and a new board", () => {
  show();
  publish();
  expect(glow()?.parentElement).toBe(tile());
  act(() => useGameStore.getState().reset());
  expect(tile()).not.toBeInTheDocument();

  setGameStoreForTest({ gameState: afterTreason });
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  expect(glow()).toBeNull();
});

it("remounts at the elapsed phase and removes the class at the paced deadline", () => {
  const view = show();
  usePreferencesStore.getState().setAnimationSpeedMultiplier(2);
  usePreferencesStore.getState().setPacingMultiplier("effects", 0.75);
  publish();
  const first = tile();
  expect(glow()?.style.animationDuration).toBe("675ms");
  act(() => vi.advanceTimersByTime(100));
  view.rerender(<Rows revision={1} />);
  expect(tile()).not.toBe(first);
  expect(glow()?.parentElement).toBe(tile());
  expect(glow()?.style.animationDelay).toBe("-100ms");
  act(() => vi.advanceTimersByTime(574));
  expect(glow()?.parentElement).toBe(tile());
  act(() => vi.advanceTimersByTime(1));
  expect(glow()).toBeNull();
  view.rerender(<Rows revision={2} />);
  expect(glow()).toBeNull();
});

it.each([1, 4])("glows on an individual staggered Rat, not a collapsed pile representing %i other Rats", (count) => {
  const dominate = gameObjectFactory.instant().withId(21).ownedBy(1).named("Dominate").withCost(["X", "Blue", "Blue"], 1).colored("Blue");
  const rat = gameObjectFactory.creature(2, 1).named("Rat Colony").withCost(["Black"], 1).colored("Black")
    .params({ incarnation: 1, card_types: { subtypes: ["Rat"] } });
  const taken = rat.withId(1);
  const stayers = Array.from({ length: count }, (_, i) => rat.withId(i + 2).ownedBy(1)
    .params({ has_summoning_sickness: true, entered_battlefield_turn: turn, power: count + 1 }));
  show(board(taken, ...stayers, onStack(dominate)).withStack(spell(21, 1, 2)).build());
  publish(board(taken.controlledBy(1).params({ has_summoning_sickness: true, power: count + 2 }),
    ...stayers.map((card) => card.params({ power: count + 2 })), resolved(dominate)).build(), [change(), leftStack(21), stackResolved(21)]);
  expect(tile()?.closest("[data-seat]")).toHaveAttribute("data-seat", "1");
  if (count === 1) {
    expect(tile()?.closest("[data-staggered-group]")).toBeInTheDocument();
    expect(glow()?.parentElement).toBe(tile());
  } else {
    expect(tile()).toHaveAttribute("data-permanent-count-anchor", "pile");
    expect(glow()).toBeNull();
  }
});

describe("mutate", () => {
  // The engine's own states and reports: Gemrazer cast on Grizzly Bears (on top, or underneath), then a
  // second Gemrazer underneath the first merge. The Bears are object 121, the two cards 128 and 129.
  type Merge = { before: GameObject; after: GameObject; card: GameObject; events: GameEvent[] };
  const { top, underneath, second } = recorded as unknown as Record<"top" | "underneath" | "second", Merge>;
  const host = top.after.id;
  const real = (permanent: GameObject, ...components: GameObject[]): GameState => {
    const state = board().build();
    // A merged card is in no zone of its own: the battlefield lists the permanent only.
    return { ...state, battlefield: [host], objects: { ...state.objects,
      ...Object.fromEntries([permanent, ...components].map((object) => [object.id, object])) } };
  };
  const mergedTile = () => document.querySelector(`[data-permanent-card="${host}"]`);
  const held = (object: GameObject, controller: number) => ({ ...object, controller });
  const handover = (from: number, to: number): GameEvent => ({
    type: "ControllerChanged", data: { object_id: host, old_controller: from, new_controller: to },
  });
  // The recorded merge with only the seat changed to 1, for the opponent's view of it.
  const seatOne = (object: GameObject) => ({ ...object, owner: 1, controller: 1 });
  const theirs: Merge = {
    before: seatOne(top.before), after: seatOne(top.after), card: seatOne(top.card),
    events: top.events.map((event) => event.type === "Mutated" ? { ...event, data: { ...event.data, controller: 1 } } : event),
  };

  it.each([
    { kind: "on top", merge: top },
    { kind: "underneath", merge: underneath },
    { kind: "on an opponent's merge", merge: theirs },
  ])("glows gold $kind", ({ merge }) => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
    show(real(merge.before));
    publish(real(merge.after, merge.card), merge.events);
    expect(glow()?.parentElement).toBe(mergedTile());
    expect(glow()).toHaveStyle({ color: "#ffd66e", animationDuration: "900ms" });
    act(() => vi.advanceTimersByTime(899));
    expect(glow()).not.toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(glow()).toBeNull();
  });

  it("glows when a remote update brings the merge through dispatch", async () => {
    show(real(top.before));
    await act(async () => {
      const done = processRemoteUpdate(
        { state: real(top.after, top.card), seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() }, top.events);
      for (let waited = 0; waited < 3000 && !useGameStore.getState().gameState?.objects[host].merged_components; waited += 50) {
        await vi.advanceTimersByTimeAsync(50);
      }
      await vi.advanceTimersByTimeAsync(0);
      await done;
    });
    expect(glow()?.parentElement).toBe(mergedTile());
    expect(glow()).toHaveStyle({ color: "#ffd66e" });
  });

  it("glows when the player's own merge choice goes through local dispatch", async () => {
    const { dispatchAction } = await vi.importActual<typeof Dispatch>("../../../game/dispatch.ts");
    // The board at the prompt: seat 0 is answering, and its spell has not merged yet. Underneath, no
    // power or toughness report comes with the merge.
    const prompt: WaitingFor = { type: "MutateMergeChoice",
      data: { player: 0, merging_id: underneath.card.id, target_id: host } };
    const state: GameState = { ...real(underneath.before, { ...underneath.card, zone: "Stack" }),
      active_player: 0, priority_player: 0, waiting_for: prompt };
    const merged = real(underneath.after, underneath.card);
    const before = mockLocalPosition(state);
    const after = { ...mockLocalPosition(merged), position: "merged" };
    const snapshot = { state: merged, localPosition: after, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() };
    const receipt: LocalMutationResult = { kind: "completed", before, after,
      outcome: { status: "applied", result: { events: underneath.events, log_entries: [] } }, pair: { kind: "read", snapshot } };
    const adapter = buildEngineAdapterMock(state, {
      getSnapshot: vi.fn(async () => snapshot),
      mutateLocal: vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>(async (_, admission) => {
        admission.posted();
        admission.settled(receipt);
        return receipt;
      }),
    });
    claimLocalInstallation(adapter);
    useGameStore.setState({ adapter, gameMode: "local", gameState: state, waitingFor: state.waiting_for, localPosition: before });
    expect(bindLocalGame(adapter, before)).toBeDefined();
    render(<Rows />);
    expect(glow()).toBeNull();
    await act(async () => {
      const done = dispatchAction({ type: "ChooseMutateMergeSide", data: { side: "Bottom" } }, 0);
      for (let waited = 0; waited < 3000 && !useGameStore.getState().gameState?.objects[host].merged_components; waited += 50) {
        await vi.advanceTimersByTimeAsync(50);
      }
      await vi.advanceTimersByTimeAsync(0);
      await done;
    });
    expect(useGameStore.getState().waitingFor?.type).toBe("Priority");
    expect(glow()?.parentElement).toBe(mergedTile());
    expect(glow()).toHaveStyle({ color: "#ffd66e" });
  });

  it.each([
    { kind: "a second merge", replace: () => publish(real(second.after, top.card, second.card), second.events) },
    { kind: "a control change", replace: () => publish(board_(held(current(), 1)), [handover(0, 1)]) },
  ])("removes the gold ring from a seat picture on $kind", ({ replace }) => {
    const { container } = show(real(top.before));
    publish(real(top.after, top.card), top.events);
    const mark = glow()!;
    expect(mark).not.toBeNull();
    const picture = mark.cloneNode(true) as HTMLSpanElement;
    carryControlGlow(mark, picture);
    container.append(picture);
    expect(picture).toBeInTheDocument();
    act(() => { replace(); });
    expect(glow()).not.toBeNull();
    expect(glow()).not.toBe(mark);
    expect(picture).not.toBeInTheDocument();
  });

  it("restarts for a second merge and lasts its own time", () => {
    show(real(top.before));
    publish(real(top.after, top.card), top.events);
    const first = glow();
    act(() => vi.advanceTimersByTime(300));
    publish(real(second.after, top.card, second.card), second.events);
    expect(glow()).not.toBe(first);
    act(() => vi.advanceTimersByTime(300));
    expect(glow()).not.toBeNull();
    act(() => vi.advanceTimersByTime(150));
    expect(glow()).toBeNull();
  });

  // The control ring always wins: gold shows only where there would be no ring for a change of controller.
  const seat = (controller: number) => getSeatColor(controller, [1, 2, 0]);
  // The merge that comes next for the permanent on the board: the first, or the second onto the merged one.
  const current = () => useGameStore.getState().gameState!.objects[host];
  // The permanent's board, with the cards merged into it still among the objects.
  const board_ = (permanent: GameObject) =>
    real(permanent, ...[top.card, second.card].filter((card) => permanent.merged_components?.includes(card.id)));
  const next = () => current().merged_components?.length ? second : top;
  const merge = (controller: number, ...reports: GameEvent[]) => {
    const step = next();
    publish(board_(held(step.after, controller)), reports.length ? reports : step.events);
  };
  const steps = {
    merge: () => merge(0),
    "control change": () => publish(board_(held(current(), 1)), [handover(0, 1)]),
    "merge, then control change in one step": () => merge(1, ...next().events, handover(0, 1)),
    "control change, then merge in one step": () => merge(1, handover(0, 1), ...next().events),
    "control there and back": () => publish(board_({ ...current() }), [handover(0, 1), handover(1, 0)]),
    "control there and back with a merge": () => merge(0, handover(0, 1), ...next().events, handover(1, 0)),
    "merge after control went there and back": () => {
      publish(board_({ ...current() }), [handover(0, 1), handover(1, 0)]);
      act(() => vi.advanceTimersByTime(50));
      merge(0);
    },
  };
  const rings = {
    no: () => show(real(top.before)),
    "the gold": () => {
      show(real(top.before));
      merge(0);
    },
    "the control": () => {
      show(real(held(top.before, 1)));
      publish(real(top.before), [handover(1, 0)]);
    },
  };
  // "kept" is the ring that was already running; the others are a new one, or none.
  const expected: Record<keyof typeof steps, Record<keyof typeof rings, "kept" | "none" | "gold" | "seat">> = {
    merge: { no: "gold", "the gold": "gold", "the control": "kept" },
    "control change": { no: "seat", "the gold": "seat", "the control": "seat" },
    "merge, then control change in one step": { no: "seat", "the gold": "seat", "the control": "seat" },
    "control change, then merge in one step": { no: "seat", "the gold": "seat", "the control": "seat" },
    "control there and back": { no: "none", "the gold": "kept", "the control": "kept" },
    "control there and back with a merge": { no: "gold", "the gold": "gold", "the control": "kept" },
    "merge after control went there and back": { no: "gold", "the gold": "gold", "the control": "kept" },
  };

  it.each(Object.entries(expected).flatMap(([step, row]) => Object.entries(row).map(([ring, result]) =>
    ({ step: step as keyof typeof steps, ring: ring as keyof typeof rings, result }))))(
    "with $ring ring running, $step shows $result", ({ step, ring, result }) => {
      rings[ring]();
      const running = glow();
      expect(running === null).toBe(ring === "no");
      act(() => vi.advanceTimersByTime(100));
      steps[step]();
      if (result === "none") {
        // The reports did arrive: no ring is not for want of a publication.
        expect(Array.from(useGameStore.getState().presentedEvents ?? [])).toEqual([handover(0, 1), handover(1, 0)]);
        return expect(glow()).toBeNull();
      }
      if (result === "kept") return expect(glow()).toBe(running);
      expect(glow()).not.toBe(running);
      expect(glow()).toHaveStyle({ color: result === "gold" ? "#ffd66e" : seat(1) });
    });

  it.each([
    { kind: "undo", end: () => useGameStore.setState({ pendingUndoId: 1 }) },
    { kind: "rewind", end: () => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 })) },
    { kind: "another game", end: () => useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 })) },
    { kind: "speed set to instant", end: () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }) },
  ])("ends the glow on $kind", ({ end }) => {
    show(real(top.before));
    publish(real(top.after, top.card), top.events);
    expect(glow()).not.toBeNull();
    act(() => { end(); });
    expect(glow()).toBeNull();
  });

  it.each([
    { kind: "history without a live report", present: false, reduced: false, speed: 1 },
    { kind: "reduced motion", present: true, reduced: true, speed: 1 },
    { kind: "instant speed", present: true, reduced: false, speed: 0 },
  ])("stays dark for $kind", ({ present, reduced, speed }) => {
    media.reduced = reduced;
    usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    show(real(top.before));
    publish(real(top.after, top.card), top.events, present);
    expect(glow()).toBeNull();
    // The same board with a live report and motion does glow.
    media.reduced = false;
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    publish(real(top.after, top.card), [...top.events]);
    expect(glow()).not.toBeNull();
  });
});

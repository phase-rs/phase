import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ObjectId, PlayerId } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "../../board/BattlefieldRow.tsx";
import { ControlCrossLayer } from "../ControlCrossLayer.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: () => <img alt="" />,
}));

const motionState = vi.hoisted(() => ({ reduced: true }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useReducedMotion: () => motionState.reduced };
});

let glowFades: Array<{ onfinish: (() => void) | null }> = [];

const ROWS = ["creatures", "lands", "support", "planeswalkers", "other"] as const;

/** jsdom lays nothing out: a card's seat and id stand for a box on screen. */
const boxOf = (element: Element): [number, number, number, number] | null => {
  const card = element.closest<HTMLElement>("[data-permanent-card]");
  const seat = element.closest<HTMLElement>("[data-test-seat]");
  if (!card || !seat) return null;
  const id = Number(card.dataset.permanentCard);
  return [100 + ((id - 1) % 8) * 120, 500 - Number(seat.dataset.testSeat) * 200, 120, 90];
};

const originals = ([
  [HTMLElement.prototype, "animate"], [HTMLElement.prototype, "offsetWidth"], [HTMLElement.prototype, "offsetHeight"],
  [HTMLElement.prototype, "getBoundingClientRect"], [HTMLImageElement.prototype, "complete"],
  [HTMLImageElement.prototype, "naturalWidth"],
] as const).map(([target, key]) => ({ target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) }));

function token(id: ObjectId, controller: PlayerId = 0, extra: Partial<GameObject> = {}): GameObject {
  const creature = { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] };
  return buildGameObject({
    id, owner: controller, controller, name: "Grizzly Bears", zone: "Battlefield",
    power: 2, toughness: 2, base_power: 2, base_toughness: 2, card_types: creature,
    color: ["Green"], base_color: ["Green"], keywords: [], base_keywords: [],
    is_token: true, display_source: "Token", ...extra,
  });
}

function aura(id: ObjectId, host: ObjectId, controller: PlayerId = 0, extra: Partial<GameObject> = {}): GameObject {
  const enchantment = { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] };
  return buildGameObject({
    id, owner: controller, controller, name: "Pacifism", zone: "Battlefield",
    card_types: enchantment, attached_to: { type: "Object", data: host }, ...extra,
  });
}

function board(objects: GameObject[]): GameState {
  return buildGameState({
    objects: buildObjectMap(...objects),
    battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
    seat_order: [0, 1],
  });
}

const changed = (id: ObjectId, from: PlayerId, to: PlayerId): GameEvent =>
  ({ type: "ControllerChanged", data: { object_id: id, old_controller: from, new_controller: to } });

/** The board's own grouped rows, one per seat. */
function Board({ seats = [0, 1] }: { seats?: PlayerId[] }) {
  const state = useGameStore((s) => s.gameState);
  return (
    <>
      {seats.map((seat) => {
        const rows = state && buildPlayerBattlefieldView(state, seat, false);
        if (!rows) return null;
        return (
          <div key={seat} data-test-seat={seat}>
            {ROWS.map((rowType) => rows[rowType].length > 0
              ? <BattlefieldRow key={rowType} groups={rows[rowType]} rowType={rowType} />
              : null)}
          </div>
        );
      })}
    </>
  );
}

const tile = (id: ObjectId = 1) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const flights = () => document.querySelectorAll<HTMLElement>("[data-control-cross]");
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

function show(state: GameState) {
  act(() => {
    useGameStore.setState({
      gameState: state,
      waitingFor: state.waiting_for,
      events: [],
      eventsPresented: false,
      legalActions: [],
      legalActionsByObject: {},
      manaPaymentPreviewSourceIds: [],
      spellCosts: {},
      pendingUndoId: null,
    });
  });
  return render(<><Board /><ControlCrossLayer /></>);
}

const commit = (gameState: GameState, events: GameEvent[] = []) =>
  act(() => { useGameStore.setState({ gameState, events, eventsPresented: true }); });

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ pendingUndoId: null });
  usePreferencesStore.setState({
    animationSpeedMultiplier: 1,
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
    battlefieldCardDisplay: "full_card",
    showKeywordStrip: false,
    tapRotation: "classic",
  });
  useUiStore.setState({
    selectedObjectId: null,
    hoveredObjectId: null,
    inspectedObjectId: null,
    combatMode: null,
    selectedAttackers: [],
    pendingBlocker: null,
    blockerAssignments: new Map(),
    combatClickHandler: null,
    selectedCardIds: [],
    pendingAbilityChoice: null,
  });
  motionState.reduced = true;
  glowFades = [];
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    media: query,
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }) as unknown as MediaQueryList);
  Object.defineProperties(HTMLElement.prototype, {
    animate: {
      configurable: true,
      value() {
        const animation = { onfinish: null, cancel: vi.fn() };
        glowFades.push(animation);
        return animation;
      },
    },
    offsetWidth: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[2] ?? 0; } },
    offsetHeight: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[3] ?? 0; } },
    getBoundingClientRect: {
      configurable: true,
      value(this: HTMLElement) {
        const [left = 0, top = 0, width = 0, height = 0] = boxOf(this) ?? [];
        return new DOMRect(left, top, width, height);
      },
    },
  });
  Object.defineProperties(HTMLImageElement.prototype, {
    complete: { configurable: true, get: () => true },
    naturalWidth: { configurable: true, get: () => 100 },
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  Reflect.deleteProperty(document, "visibilityState");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("ControlCrossLayer on the grouped board", () => {
  it("veils the landing pile while its copy flies when every card in it changed controller", () => {
    const before = [1, 2, 3, 4, 5].map((id) => token(id, 0));
    show(board(before));
    const after = before.map((object) => token(object.id, 1));
    commit(board(after), before.map((object) => changed(object.id, 0, 1)));

    expect(flights()).toHaveLength(1);
    expect(tile(1)).toHaveAttribute("data-grouped-ids", "1 2 3 4 5");
    expect(tile(1)).toHaveAttribute("data-control-crossing");
  });

  it("leaves a landing pile painted when it also stands for a card that did not cross", () => {
    const stayers = [6, 7, 8, 9].map((id) => token(id, 1));
    show(board([token(1, 0), ...stayers]));
    commit(board([token(1, 1), ...stayers]), [changed(1, 0, 1)]);

    expect(flights()).toHaveLength(1);
    expect(tile(1)).toHaveAttribute("data-grouped-ids", "1 6 7 8 9");
    expect(tile(1)).not.toHaveAttribute("data-control-crossing");
  });

  it("leaves the tile painted when it becomes a pile around cards that did not cross mid-flight", async () => {
    show(board([token(1, 0)]));
    commit(board([token(1, 1)]), [changed(1, 0, 1)]);
    expect(flights()).toHaveLength(1);
    expect(tile(1)).toHaveAttribute("data-control-crossing");

    await pass(100);
    commit(board([1, 2, 3, 4, 5].map((id) => token(id, 1))));

    await pass(20);
    expect(flights()).toHaveLength(1);
    expect(tile(1)).toHaveAttribute("data-grouped-ids", "1 2 3 4 5");
    expect(tile(1)).not.toHaveAttribute("data-control-crossing");
  });

  // An Aura that gives control attaches in the same update, and leaving gives the card back in one.
  it.each<[string, ObjectId[], ObjectId[]]>([
    ["arrives", [], [2]],
    ["leaves", [2], []],
  ])("still flies when an attachment %s in the update that changes control", async (_name, was, is) => {
    const worn = aura(2, 1, 0);
    show(board([token(1, 0, { attachments: was }), ...(was.length ? [worn] : [])]));
    commit(board([token(1, 1, { attachments: is }), ...(is.length ? [worn] : [])]), [changed(1, 0, 1)]);

    await pass(20);
    expect(flights()).toHaveLength(1);
  });

  // A stack of attachments mounts only its first card until the host is picked.
  it("keeps flying when picking the card unfolds its attachments", async () => {
    const worn = [aura(2, 1, 0), aura(3, 1, 0)];
    show(board([token(1, 0, { attachments: [2, 3] }), ...worn]));
    commit(board([token(1, 1, { attachments: [2, 3] }), ...worn]), [changed(1, 0, 1)]);
    expect(flights()).toHaveLength(1);
    expect(tile(1).querySelectorAll("[data-permanent-card]")).toHaveLength(1);

    await pass(100);
    act(() => { useUiStore.getState().selectObject(1); });
    await pass(20);
    expect(tile(1).querySelectorAll("[data-permanent-card]")).toHaveLength(2);
    expect(flights()).toHaveLength(1);
  });

  it.each<[string, (host: GameObject, worn: GameObject) => GameObject[]]>([
    ["leaves the battlefield", (host: GameObject, worn: GameObject) => [
      { ...host, attachments: [] },
      { ...worn, attached_to: null, zone: "Graveyard" as const },
    ]],
    ["moves to another host", (host: GameObject, worn: GameObject) => [
      { ...host, attachments: [] },
      token(3, 1, { name: "Savannah Lions", attachments: [2] }),
      { ...worn, attached_to: { type: "Object" as const, data: 3 } },
    ]],
  ])("ends the flight when an attachment %s mid-flight", async (_name, change) => {
    const worn = aura(2, 1, 0);
    show(board([token(1, 0, { attachments: [2] }), worn]));
    const landed = token(1, 1, { attachments: [2] });
    commit(board([landed, worn]), [changed(1, 0, 1)]);
    expect(flights()).toHaveLength(1);
    expect(tile(1).querySelector('[data-permanent-card="2"]')).not.toBeNull();

    await pass(100);
    commit(board(change(landed, worn)));

    await pass(20);
    expect(flights()).toHaveLength(0);
    expect(tile(1)).not.toHaveAttribute("data-control-crossing");
    expect(tile(1)).not.toHaveAttribute("data-control-still");
  });
});

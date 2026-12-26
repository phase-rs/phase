/**
 * A cast and its cancellation beside a failed spell's grey card, in legal order.
 *
 * CR 117.4 and 601.2i: no spell resolves while another cast is being finished,
 * so Bolt fails first, alone on the stack. Its report holds the grey stack card for 450 ms while the player has
 * priority. Only then may a cast be announced:
 *
 * - The player's own Unsummon through dispatchAction: announcing it pushes a
 *   placeholder StackEntry, so the local stack-change rule ends Bolt's hold at
 *   the announcement; cancelling then returns Unsummon on its own flight/veil.
 * - The opponent's cast through processRemoteUpdate: remote updates never run
 *   the local hold-ending rule, so its announcement and cancellation are issued
 *   and committed while Bolt's hold is live; Bolt's hold, waiting flight and
 *   veil keep their own lifetime.
 *
 * No legal order lets the viewer press a card returning to the viewer's own
 * hand during the hold: the viewer's own announcement ends the hold first, and
 * an opponent's cancelled cast returns to the opponent's hand.
 */
import { act, cleanup, render } from "@testing-library/react";
import type { CSSProperties, ReactNode, RefObject } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Motion caches the media-query listener and captures RAF. Install both before
// imports; keep the real JS driver instead of Happy DOM's WAAPI.
const browser = vi.hoisted(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "performance", "requestAnimationFrame", "cancelAnimationFrame"],
  });
  const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: vi.fn((query: string) => ({
      get matches() { return query === "(prefers-reduced-motion)" && false; },
      media: query,
      addEventListener: (_type: string, _listener: () => void) => {},
      removeEventListener: (_type: string, _listener: () => void) => {},
      addListener: (_listener: () => void) => {},
      removeListener: (_listener: () => void) => {},
    })),
  });
  const animate = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  const htmlAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
  Reflect.deleteProperty(Element.prototype, "animate");
  Reflect.deleteProperty(HTMLElement.prototype, "animate");
  // Motion captures requestAnimationFrame at import. Keep a dispatcher in
  // place so the per-test recorder also sees its frames.
  const fakeRequestAnimationFrame = globalThis.requestAnimationFrame;
  const fakeCancelAnimationFrame = globalThis.cancelAnimationFrame;
  const rafHook: { current: ((callback: FrameRequestCallback) => number) | null } = { current: null };
  const cafHook: { current: ((id: number) => void) | null } = { current: null };
  globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) =>
    rafHook.current ? rafHook.current(callback) : fakeRequestAnimationFrame.call(globalThis, callback)
  ) as typeof requestAnimationFrame;
  globalThis.cancelAnimationFrame = ((id: number) =>
    cafHook.current ? cafHook.current(id) : fakeCancelAnimationFrame.call(globalThis, id)
  ) as typeof cancelAnimationFrame;
  return {
    animate,
    htmlAnimate,
    matchMedia,
    fakeRequestAnimationFrame,
    fakeCancelAnimationFrame,
    rafHook,
    cafHook,
  };
});

const flightLaunches = vi.hoisted(() => [] as Array<{ objectId: number; mode: string }>);

// Count one launch per mounted arc, while keeping the real Classic flight DOM.
vi.mock("../../components/animation/CastArcAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/animation/CastArcAnimation.tsx")>();
  const { createElement, useLayoutEffect } = await import("react");
  type Props = Parameters<typeof actual.CastArcAnimation>[0];
  function CountingCastArcAnimation(props: Props) {
    // The arc's props are fixed when it launches; record that mount once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    useLayoutEffect(() => {
      flightLaunches.push({ objectId: props.board.objectId, mode: props.mode });
    }, []);
    return createElement(actual.CastArcAnimation, props);
  }
  return { ...actual, CastArcAnimation: CountingCastArcAnimation };
});

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return {
    ...actual,
    useReducedMotion: () => false,
    AnimatePresence: ({ children }: { children: ReactNode }) => <>{children}</>,
  };
});
vi.mock("../../components/flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children, style }: { children: ReactNode; style?: CSSProperties }) => (
    <div data-testid="stack-widget" data-flex-zone="stackPanel" style={style}>{children}</div>
  ),
}));
vi.mock("../../components/animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../components/animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../../hooks/useLocalizedCardContent.ts", () => ({ useLocalizedCardContent: () => null }));
vi.mock("../../components/animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../hooks/useIsMobile.ts", () => ({ useIsMobile: () => false }));

import type { GameAction, GameEvent, GameState, StackEntryDisplay } from "../../adapter/types.ts";
import { HIDDEN_CARD_NAME, nextSnapshotSeq } from "../../adapter/types.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import { drawnPendingCastHold } from "../../animation/stackAnchor.ts";
import {
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../animation/targetsIllegalCues.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { PlayerHand } from "../../components/hand/PlayerHand.tsx";
import { StackDisplay } from "../../components/stack/StackDisplay.tsx";
import { flightVeilAt, flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../utils/stackThroughput.ts";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle, processRemoteUpdate } from "../dispatch.ts";

const BOLT = 70;
const UNSUMMON = 71;
const BEARS = 150;
const BOUNCED_BEARS = 151;
const ISLANDS = [160, 161];
const CANCEL: GameAction = { type: "CancelCast" };
/** Paid by hand: with Auto the engine taps the Island and never stops at the
 *  payment prompt, where a cast can still be cancelled. */
const CAST: GameAction = {
  type: "CastSpell",
  data: { object_id: UNSUMMON, card_id: 71, targets: [BEARS], payment_mode: { type: "Manual" } },
};
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const boltStack = buildGameObject({
  id: BOLT,
  card_id: 70,
  name: "Lightning Bolt",
  zone: "Stack",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});
const boltGraveyard = { ...boltStack, zone: "Graveyard" as const };

/** Unsummon — “Return target creature to its owner's hand.” The
 * engine leaves the card object in its origin zone (Hand) while the announced
 * cast sits on the stack as a placeholder StackEntry. */
const unsummonHand = buildGameObject({
  id: UNSUMMON,
  card_id: 71,
  name: "Unsummon",
  zone: "Hand",
  owner: 0,
  controller: 0,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  mana_cost: { type: "Cost", generic: 0, shards: ["Blue"] },
});

/** CR 400.2: the opponent's hand is hidden from the viewer. The engine's
 * projection (`crates/engine/src/game/visibility.rs::hide_card`) renames the
 * card Hidden Card, clears its printed characteristics, marks it face down,
 * and redacts `card_id` to 0. */
const hiddenUnsummonHand = buildGameObject({
  id: UNSUMMON,
  card_id: 0,
  name: HIDDEN_CARD_NAME,
  zone: "Hand",
  owner: 1,
  controller: 1,
  face_down: true,
  display_visible_to_viewer: false,
  card_types: { supertypes: [], core_types: [], subtypes: [] },
  mana_cost: { type: "NoCost" },
});

/** Grizzly Bears — the creature Unsummon targets. */
const grizzlyBears = buildGameObject({
  id: BEARS,
  card_id: BEARS,
  name: "Grizzly Bears",
  zone: "Battlefield",
  owner: 1,
  controller: 1,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
  power: 2,
  toughness: 2,
  base_power: 2,
  base_toughness: 2,
});

/** Bolt's target: another Grizzly Bears, already back in its owner's hand. */
const bouncedBears = buildGameObject({
  id: BOUNCED_BEARS,
  card_id: 0,
  name: HIDDEN_CARD_NAME,
  zone: "Hand",
  owner: 1,
  controller: 1,
  face_down: true,
  display_visible_to_viewer: false,
  card_types: { supertypes: [], core_types: [], subtypes: [] },
  mana_cost: { type: "NoCost" },
});

/** One untapped Island each: either player can pay {U}, or cancel instead. */
const islands = ISLANDS.map((id, seat) => buildGameObject({
  id,
  card_id: id,
  name: "Island",
  zone: "Battlefield",
  owner: seat,
  controller: seat,
  display_visible_to_viewer: true,
  card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
}));

const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: BOUNCED_BEARS }] } } },
});
/** The placeholder the engine pushes at announcement carries no finalized
 * ability and 0 actual mana spent (`casting.rs::announce_spell_on_stack`). */
const unsummonPlaceholderEntry = buildStackEntry({
  id: UNSUMMON,
  source_id: UNSUMMON,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 71, actual_mana_spent: 0 } },
});
/** The opponent's hidden cast: the viewer projection redacts the placeholder's
 * card_id (visibility.rs) and its stack entry stays pending. */
const hiddenUnsummonPlaceholderEntry = buildStackEntry({
  id: UNSUMMON,
  source_id: UNSUMMON,
  controller: 1,
  kind: { type: "Spell", data: { card_id: 0, actual_mana_spent: 0 } },
});

const boltDetails: StackEntryDisplay = {
  source_name: "Lightning Bolt",
  kind_label: "Spell",
  ability_description: "Lightning Bolt deals 3 damage to any target.",
  controller: 0,
};
const unsummonDetails: StackEntryDisplay = {
  source_name: "Unsummon",
  kind_label: "Spell",
  is_pending: true,
  controller: 0,
};
const hiddenUnsummonDetails: StackEntryDisplay = {
  source_name: HIDDEN_CARD_NAME,
  kind_label: "Spell",
  is_pending: true,
  controller: 1,
};

const exitBolt: GameEvent = {
  type: "ZoneChanged",
  data: { object_id: BOLT, from: "Stack", to: "Graveyard" },
};
const boltReport: GameEvent = {
  type: "StackResolved",
  data: { object_id: BOLT, outcome: "AllTargetsIllegal" },
};
/** CR 117.3d: seat 0 passes; the engine's event names the seat that receives priority. */
const priorityPassed: GameEvent = {
  type: "PriorityPassed",
  data: { player_id: 1 },
};
/** CR 601.2a: announcing a cast pushes the placeholder StackEntry
 * (`casting.rs::announce_spell_on_stack` → `stack.rs::push_to_stack`'s
 * `StackPushed`). No SpellCast event fires until the cast completes. */
const announced: GameEvent = {
  type: "StackPushed",
  data: { object_id: UNSUMMON },
};
/** CR 601.2 + CR 733.1: an undone cast removes the placeholder and emits one
 * SpellCastCancelled naming its caster and origin zone
 * (`crates/engine/src/game/casting.rs::handle_cancel_cast`). */
const cancelled = (playerId: number): GameEvent => ({
  type: "SpellCastCancelled",
  data: { player_id: playerId, object_id: UNSUMMON, returned_to: "Hand" },
});

function states(): {
  beforeBolt: GameState;
  afterBolt: GameState;
  beforeBoltOpponent: GameState;
  afterBoltOpponent: GameState;
  afterLocalAnnounce: GameState;
  afterLocalCancel: GameState;
  afterPriorityPass: GameState;
  afterOpponentAnnounce: GameState;
  afterOpponentCancel: GameState;
} {
  const viewerPlayers = () => buildPlayers([{ id: 0, hand: [UNSUMMON] }, { id: 1, hand: [BOUNCED_BEARS] }]);
  const opponentPlayers = () => buildPlayers([{ id: 0 }, { id: 1, hand: [UNSUMMON, BOUNCED_BEARS] }]);
  const withBoltInGraveyard = (players: GameState["players"]) =>
    players.map((player) => player.id === 0 ? { ...player, graveyard: [BOLT] } : player);
  const pendingCast = (cardId: number) => buildPendingCast({
    object_id: UNSUMMON,
    card_id: cardId,
    ability: { targets: [{ Object: BEARS }] },
    cost: { type: "Cost", generic: 0, shards: ["Blue"] },
  });
  const beforeBolt = buildGameState({
    players: viewerPlayers(),
    objects: buildObjectMap(boltStack, unsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [boltEntry],
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    derived: { stack_entry_details: { [String(BOLT)]: boltDetails } },
  });
  const afterBolt = buildGameState({
    players: withBoltInGraveyard(viewerPlayers()),
    objects: buildObjectMap(boltGraveyard, unsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    derived: { stack_entry_details: {} },
  });
  const beforeBoltOpponent = buildGameState({
    players: opponentPlayers(),
    objects: buildObjectMap(boltStack, hiddenUnsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [boltEntry],
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    derived: { stack_entry_details: { [String(BOLT)]: boltDetails } },
  });
  const afterBoltOpponent = buildGameState({
    players: withBoltInGraveyard(opponentPlayers()),
    objects: buildObjectMap(boltGraveyard, hiddenUnsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    derived: { stack_entry_details: {} },
  });
  const afterLocalAnnounce = buildGameState({
    players: withBoltInGraveyard(viewerPlayers()),
    objects: buildObjectMap(boltGraveyard, unsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [unsummonPlaceholderEntry],
    waiting_for: buildManaPaymentWaitingFor({ data: { player: 0 } }),
    has_pending_cast: true,
    pending_cast: pendingCast(71),
    derived: { stack_entry_details: { [String(UNSUMMON)]: unsummonDetails } },
  });
  const afterLocalCancel = buildGameState({
    players: withBoltInGraveyard(viewerPlayers()),
    objects: buildObjectMap(boltGraveyard, unsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    derived: { stack_entry_details: {} },
  });
  const afterPriorityPass = buildGameState({
    players: withBoltInGraveyard(opponentPlayers()),
    objects: buildObjectMap(boltGraveyard, hiddenUnsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
    priority_player: 1,
    priority_pass_count: 1,
    derived: { stack_entry_details: {} },
  });
  const afterOpponentAnnounce = buildGameState({
    players: withBoltInGraveyard(opponentPlayers()),
    objects: buildObjectMap(boltGraveyard, hiddenUnsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [hiddenUnsummonPlaceholderEntry],
    waiting_for: buildManaPaymentWaitingFor({ data: { player: 1 } }),
    priority_player: 1,
    has_pending_cast: true,
    pending_cast: pendingCast(0),
    derived: { stack_entry_details: { [String(UNSUMMON)]: hiddenUnsummonDetails } },
  });
  const afterOpponentCancel = buildGameState({
    players: withBoltInGraveyard(opponentPlayers()),
    objects: buildObjectMap(boltGraveyard, hiddenUnsummonHand, grizzlyBears, bouncedBears, ...islands),
    battlefield: [BEARS, ...ISLANDS],
    stack: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
    priority_player: 1,
    derived: { stack_entry_details: {} },
  });
  return {
    beforeBolt,
    afterBolt,
    beforeBoltOpponent,
    afterBoltOpponent,
    afterLocalAnnounce,
    afterLocalCancel,
    afterPriorityPass,
    afterOpponentAnnounce,
    afterOpponentCancel,
  };
}

class IdentityMatrix {
  a = 1; b = 0; c = 0; d = 1; e = 0; f = 0;
  m41 = 0; m42 = 0;
  scale(_x?: number, _y?: number) { return this; }
  rotate(_angle?: number) { return this; }
  multiply(_other: unknown) { return this; }
}

function greyRow(id: number): HTMLElement | null {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`);
}

function greyFilter(id: number): string | undefined {
  return greyRow(id)?.querySelector<HTMLElement>("div.overflow-hidden")?.style.filter;
}

function launchesFor(id: number): Array<{ objectId: number; mode: string }> {
  return flightLaunches.filter((launch) => launch.objectId === id);
}

async function flushMicrotasks(times = 20): Promise<void> {
  for (let i = 0; i < times; i++) await Promise.resolve();
}

function resetAll(): void {
  cleanup();
  abandonPendingDispatches();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState(useUiStore.getInitialState());
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  document.body.replaceChildren();
  resetStackThroughput();
  flightLaunches.length = 0;
  vi.clearAllTimers();
}

let recorder!: RequestRecorder;

beforeEach(() => {
  resetAll();
  recorder = installRequestRecorder();
  vi.stubGlobal("DOMMatrixReadOnly", IdentityMatrix);
  vi.stubGlobal("DOMMatrix", IdentityMatrix);
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(),
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    cardPreviewHoverDelayMs: 0,
    showOwnerPrintings: false,
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
  const originalRect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.hasAttribute("data-stack-entry") || this.hasAttribute("data-grouped-ids")) {
      return new DOMRect(100, 100, 112, 156);
    }
    if (this.getAttribute("data-testid") === "stack-panel") {
      return new DOMRect(200, 80, 240, 400);
    }
    return originalRect.call(this);
  });
});

afterEach(() => {
  recorder.restore();
  resetAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

afterAll(() => {
  vi.useRealTimers();
  if (browser.matchMedia) Object.defineProperty(window, "matchMedia", browser.matchMedia);
  else Reflect.deleteProperty(window, "matchMedia");
  if (browser.animate) Object.defineProperty(Element.prototype, "animate", browser.animate);
  else Reflect.deleteProperty(Element.prototype, "animate");
  if (browser.htmlAnimate) Object.defineProperty(HTMLElement.prototype, "animate", browser.htmlAnimate);
  else Reflect.deleteProperty(HTMLElement.prototype, "animate");
});

function mountPendingCastHold(): HTMLElement {
  const hold = document.createElement("div");
  hold.setAttribute("data-pending-cast-hold", String(UNSUMMON));
  hold.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
  Object.defineProperty(hold, "offsetWidth", { value: 100 });
  Object.defineProperty(hold, "offsetHeight", { value: 140 });
  document.body.append(hold);
  return hold;
}

/** Seat 1's hand row, where a card returning to the opponent's hidden hand lands. */
function mountOpponentHand(): HTMLElement {
  const hand = document.createElement("div");
  hand.setAttribute("data-draw-hand", "1");
  hand.getBoundingClientRect = () => new DOMRect(450, 10, 100, 40);
  Object.defineProperty(hand, "offsetWidth", { value: 100 });
  Object.defineProperty(hand, "offsetHeight", { value: 40 });
  document.body.append(hand);
  return hand;
}

function mountWorld(state: GameState) {
  useGameStore.setState({
    adapter: null,
    gameMode: "ai",
    aiSeatIds: [],
    gameState: state,
    waitingFor: state.waiting_for,
    lastCommittedSeq: 0,
    pendingUndoId: null,
    eventHistory: [],
    events: [],
    logHistory: [],
    nextLogSeq: 0,
  });
  return render(
    <>
      <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      <AnimationOverlay containerRef={containerRef} />
      <PlayerHand />
    </>,
  );
}

function attachHandCardRects(card: HTMLElement): void {
  const anchor = card.querySelector<HTMLElement>("[data-draw-hand-card]");
  expect(anchor, "the real hand card has its measured anchor").not.toBeNull();
  if (!anchor) return;
  anchor.getBoundingClientRect = () => new DOMRect(120, 400, 60, 84);
  Object.defineProperty(anchor, "offsetWidth", { configurable: true, value: 60 });
  Object.defineProperty(anchor, "offsetHeight", { configurable: true, value: 84 });
}

/**
 * Bolt fails through the real remote dispatch while it is the only spell on the
 * stack. Its exit step lasts 400 ms, its hold starts with that step and is kept
 * open until the commit, leaving 50 ms of its 450 ms clock at the commit. Player
 * 0 has priority and Unsummon is still in hand.
 */
async function startBoltFailure(scenario: "viewer" | "opponent" = "viewer") {
  const all = states();
  const beforeBolt = scenario === "viewer" ? all.beforeBolt : all.beforeBoltOpponent;
  const afterBolt = scenario === "viewer" ? all.afterBolt : all.afterBoltOpponent;
  const view = mountWorld(beforeBolt);
  const startedAt = performance.now();
  const seq = nextSnapshotSeq();
  let run!: Promise<void>;
  await act(async () => {
    run = processRemoteUpdate(
      { state: afterBolt, legalResult: buildLegalActionsResult(), seq },
      [exitBolt, boltReport],
      [],
    );
    await flushMicrotasks(10);
  });
  expect(useGameStore.getState().lastCommittedSeq, "Bolt's failed step has not committed yet").toBe(0);
  expect(targetsIllegalHoldFor(BOLT), "Bolt's hold starts with its failed report").toBeDefined();

  await act(async () => {
    await vi.advanceTimersByTimeAsync(400);
    await flushMicrotasks(30);
  });
  expect(useGameStore.getState().lastCommittedSeq, "Bolt's snapshot commits after its 400 ms exit step").toBe(seq);
  expect(isDispatchIdle(), "Bolt's remote update settled").toBe(true);
  await Promise.allSettled([run]);

  expect(greyRow(BOLT), "Bolt's held grey card is on the stack").not.toBeNull();
  expect(greyFilter(BOLT), "Bolt's held card is grey").toBe("grayscale(1) brightness(0.72)");
  expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is still live after the commit").toBeDefined();
  expect(launchesFor(BOLT), "Bolt's flight waits for its hold").toEqual([]);
  expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).toBeNull();
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's flight took its veil at the commit").toBe(true);
  return { view, startedAt, boltSeq: seq, beforeBolt, afterBolt };
}

async function finishRuns(runs: Array<Promise<unknown> | undefined>): Promise<void> {
  abandonPendingDispatches();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(2000);
    await flushMicrotasks(20);
  });
  await Promise.allSettled(runs.filter((run): run is Promise<unknown> => run !== undefined));
}

async function advanceFrames(count: number): Promise<void> {
  for (let frame = 0; frame < count; frame++) {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(16);
      await flushMicrotasks(10);
    });
  }
}

interface RecordedRequest {
  id: number;
  kind: "timeout" | "interval" | "animationFrame";
  /** The delay passed to setTimeout/setInterval (omitted for animation frames). */
  delayMs?: number;
  /** Creation stack of the request. */
  stack: string;
}

interface RequestRecorder {
  /** Requests allocated and not yet fired (timeouts) or cancelled (intervals,
   *  animation frames). */
  live(): RecordedRequest[];
  restore(): void;
}

const PRESENTATION_MODULE_PATHS = [
  "client/src/animation/",
  "client/src/components/animation/",
  "client/src/components/stack/",
  "client/src/hooks/useFlightVeil.ts",
  "client/src/hooks/useLiveElementRects.ts",
  "client/src/hooks/usePendingCastSlotRect.ts",
  "client/src/stores/animationStore.ts",
] as const;

/** The two non-presentation sources allowed to keep running. The priority light
 * waits 2 s on its own timer whenever a player holds priority. The hand's
 * drop-position arrow bounces forever while the hand is mounted
 * (`client/src/components/hand/PlayerHand.tsx:915-917`, `repeat: Infinity`),
 * driven by framer-motion's frame loop. Its frames are created inside
 * motion-dom's `processBatch`, so the stack names that exact file and function. */
const ALLOWED_NON_PRESENTATION_SOURCES = [
  {
    file: "motion-dom/dist/es/frameloop/batcher.mjs",
    frame: "processBatch",
    reason: "framer-motion frame loop for PlayerHand.tsx:915-917's infinite drop-arrow bounce",
  },
  {
    file: "useRosePriorityLight.ts",
    frame: "attendPriorityPause",
    reason: "the priority light's own wait while a player holds priority",
  },
];

function stackLines(stack: string): string[] {
  return stack
    .split("\n")
    .slice(1)
    .map((line) => line.trim())
    .filter(Boolean)
    .slice(0, 5);
}

function describeLiveRequests(live: readonly RecordedRequest[], timerCount: number): string {
  const total = `vi.getTimerCount() = ${timerCount}; recorder live = ${live.length}`;
  if (live.length === 0) return total;
  return [
    total,
    ...live.map((request, index) => {
      const frames = stackLines(request.stack);
      const delay = request.delayMs === undefined ? "" : `, delay ${request.delayMs} ms`;
      return [
        `live request ${index + 1}: ${request.kind}${delay}`,
        ...(frames.length > 0 ? frames : ["(no creation stack)"]),
      ].join("\n");
    }),
  ].join("\n\n");
}

/** Wrap the fake clock's timers and animation frames so every request
 * allocated from before Bolt fails to the final assertion is accounted for
 * with its creation stack (and delay for timers). Animation frames are also
 * wrapped through the hoisted dispatcher so framer-motion's captured
 * requestAnimationFrame is recorded. Restores what it wrapped. */
function installRequestRecorder(): RequestRecorder {
  const saved = {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    setInterval: globalThis.setInterval,
    clearInterval: globalThis.clearInterval,
  };
  const live = new Map<number, RecordedRequest>();

  const recordSet = (kind: "timeout" | "interval", setTimer: typeof setTimeout): typeof setTimeout => {
    return ((handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
      const delayMs = typeof timeout === "number" ? timeout : 0;
      const record: RecordedRequest = {
        id: 0,
        kind,
        delayMs,
        stack: new Error(`timer ${kind} ${delayMs}ms`).stack ?? "",
      };
      const wrapped = typeof handler === "function" && kind === "timeout"
        ? (...callbackArgs: unknown[]) => {
            live.delete(record.id);
            (handler as (...rest: unknown[]) => void)(...callbackArgs);
          }
        : handler;
      const id = setTimer.call(globalThis, wrapped as never, timeout, ...args) as unknown as number;
      record.id = id;
      live.set(id, record);
      return id;
    }) as unknown as typeof setTimeout;
  };

  const recordClear = (clearTimer: typeof clearTimeout): typeof clearTimeout => {
    return ((id?: number) => {
      if (id !== undefined) live.delete(id);
      return clearTimer.call(globalThis, id as never);
    }) as unknown as typeof clearTimeout;
  };

  browser.rafHook.current = (callback) => {
    const record: RecordedRequest = {
      id: 0,
      kind: "animationFrame",
      stack: new Error("requestAnimationFrame").stack ?? "",
    };
    const wrapped: FrameRequestCallback = (time) => {
      live.delete(record.id);
      callback(time);
    };
    const id = browser.fakeRequestAnimationFrame.call(globalThis, wrapped);
    record.id = id;
    live.set(id, record);
    return id;
  };
  browser.cafHook.current = (id) => {
    live.delete(id);
    browser.fakeCancelAnimationFrame.call(globalThis, id);
  };

  globalThis.setTimeout = recordSet("timeout", saved.setTimeout);
  globalThis.setInterval = recordSet(
    "interval",
    saved.setInterval as unknown as typeof setTimeout,
  ) as typeof setInterval;
  globalThis.clearTimeout = recordClear(saved.clearTimeout);
  globalThis.clearInterval = recordClear(
    saved.clearInterval as unknown as typeof clearTimeout,
  ) as typeof clearInterval;

  return {
    live: () => [...live.values()],
    restore: () => {
      globalThis.setTimeout = saved.setTimeout;
      globalThis.clearTimeout = saved.clearTimeout;
      globalThis.setInterval = saved.setInterval;
      globalThis.clearInterval = saved.clearInterval;
      browser.rafHook.current = null;
      browser.cafHook.current = null;
    },
  };
}

function expectNothingLeftFor(recorder: RequestRecorder, ...ids: number[]): void {
  const state = useAnimationStore.getState();
  expect(getTargetsIllegalCuesSnapshot(), "no all-targets-illegal cue remains").toEqual([]);
  expect(document.querySelectorAll("[data-board-card-flight]"), "no card flight arc remains").toHaveLength(0);
  expect(document.querySelector("[data-pending-cast-hold]"), "no pending-cast hold remains").toBeNull();
  for (const id of ids) {
    expect(targetsIllegalHoldFor(id), `no targets-illegal hold remains for ${id}`).toBeUndefined();
    expect(state.flightVeilScopes.has(id), `no flight veil scope remains for ${id}`).toBe(false);
    expect(state.flightVeiledObjectIds.has(id), `no flight veil id remains for ${id}`).toBe(false);
    expect(flightVeilCovers(state, id), `no flight veil covers ${id}`).toBe(false);
  }
  const live = recorder.live();
  const timerCount = vi.getTimerCount();
  const liveDescription = describeLiveRequests(live, timerCount);
  expect(
    live
      .filter((request) => PRESENTATION_MODULE_PATHS.some((path) => request.stack.includes(path)))
      .map(({ kind, delayMs }) => (delayMs === undefined ? { kind } : { kind, delayMs })),
    `no presentation module request remains\n\n${liveDescription}`,
  ).toEqual([]);
  expect(
    live
      .filter((request) => !ALLOWED_NON_PRESENTATION_SOURCES.some(({ file, frame }) =>
        request.stack.includes(file) && request.stack.includes(frame)))
      .map(({ kind, delayMs }) => (delayMs === undefined ? { kind } : { kind, delayMs })),
    `no live request remains except ${ALLOWED_NON_PRESENTATION_SOURCES.map(({ reason }) => reason).join(" and ")}\n\n${liveDescription}`,
  ).toEqual([]);
  expect(
    live.length,
    `recorder tracks ${live.length} live request(s) but vi.getTimerCount() is ${timerCount}\n\n${liveDescription}`,
  ).toBe(timerCount);
}

describe("a cancelled cast beside Bolt's held grey card", () => {
  it("ends Bolt's hold when the player's own cast announcement puts its placeholder on the stack, then returns the cancelled Unsummon on its own", async () => {
    const { view, startedAt, boltSeq } = await startBoltFailure();
    const { afterBolt, afterLocalAnnounce, afterLocalCancel } = states();

    // Before the cast: the hold is live on the committed board, holding Bolt's
    // grey card and its waiting flight behind its veil.
    expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is live before the cast").toBeDefined();
    expect(greyRow(BOLT), "Bolt's grey card is up before the cast").not.toBeNull();
    expect(greyFilter(BOLT)).toBe("grayscale(1) brightness(0.72)");
    expect(launchesFor(BOLT), "Bolt's flight waits for its hold").toEqual([]);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's hold took its veil").toBe(true);

    const announceSeq = nextSnapshotSeq();
    const submitAnnounce = vi.fn().mockResolvedValue({ events: [announced] });
    useGameStore.setState({
      adapter: buildEngineAdapterMock(afterBolt, {
        submitAction: submitAnnounce,
        getSnapshot: vi.fn().mockResolvedValue({
          state: afterLocalAnnounce,
          legalResult: buildLegalActionsResult(),
          seq: announceSeq,
        }),
      }),
      gameMode: "ai",
      aiSeatIds: [],
      waitingFor: afterBolt.waiting_for,
    });
    let castRun: Promise<void> | undefined;
    let manualHold: HTMLElement | undefined;
    try {
      await act(async () => {
        castRun = dispatchAction(CAST, 0);
        await flushMicrotasks(50);
      });

      // CR 601.2a: the placeholder StackEntry changes the stack, so the local
      // stack-change rule ends the hold at the announcement — before the 450 ms
      // natural end and before the announcement's own animation commits.
      expect(submitAnnounce, "the player's CastSpell reached the engine").toHaveBeenCalledExactlyOnceWith(CAST, 0);
      expect(useGameStore.getState().lastCommittedSeq, "the announcement has not committed yet").toBe(boltSeq);
      expect(performance.now(), "the hold ended before its natural 450 ms").toBeLessThan(startedAt + 450);
      expect(targetsIllegalHoldFor(BOLT), "the announcement's stack change ended Bolt's hold").toBeUndefined();
      expect(getTargetsIllegalCuesSnapshot(), "Bolt's grey cue ended with the hold").toEqual([]);
      expect(greyRow(BOLT), "Bolt's grey card ended with the hold").toBeNull();
      expect(launchesFor(BOLT), "Bolt's flight launches once when its hold ends").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).not.toBeNull();

      // The announcement step commits the placeholder on the stack and the
      // mana-payment prompt; Unsummon's card object stays in hand.
      for (let step = 0; step < 100 && useGameStore.getState().lastCommittedSeq !== announceSeq; step++) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(10);
          await flushMicrotasks(20);
        });
      }
      await act(async () => { await flushMicrotasks(60); });
      expect(useGameStore.getState().lastCommittedSeq, "the announcement commits").toBe(announceSeq);
      expect(isDispatchIdle(), "the cast announcement settled").toBe(true);
      expect(useGameStore.getState().gameState?.stack.map((entry) => entry.id)).toEqual([UNSUMMON]);
      expect(useGameStore.getState().gameState?.pending_cast?.object_id).toBe(UNSUMMON);
      expect(greyRow(UNSUMMON), "Unsummon's placeholder stack entry is live").not.toBeNull();

      manualHold = mountPendingCastHold();
      const cancelSeq = nextSnapshotSeq();
      const submitCancel = vi.fn().mockResolvedValue({ events: [cancelled(0)] });
      useGameStore.setState({
        adapter: buildEngineAdapterMock(afterLocalAnnounce, {
          submitAction: submitCancel,
          getSnapshot: vi.fn().mockResolvedValue({
            state: afterLocalCancel,
            legalResult: buildLegalActionsResult(),
            seq: cancelSeq,
          }),
        }),
        gameMode: "ai",
        aiSeatIds: [],
        waitingFor: afterLocalAnnounce.waiting_for,
      });
      let cancelRun: Promise<void> | undefined;
      try {
        await act(async () => {
          cancelRun = dispatchAction(CANCEL, 0);
          await flushMicrotasks(50);
        });
        expect(submitCancel, "the player's CancelCast reached the engine").toHaveBeenCalledExactlyOnceWith(CANCEL, 0);
        expect(useGameStore.getState().lastCommittedSeq, "the cancel has not committed yet").toBe(announceSeq);
        expect(launchesFor(UNSUMMON).filter((launch) => launch.mode === "stack-transfer"),
          "the cancel's return flight waits for its commit").toEqual([]);
        for (let step = 0; step < 20 && useGameStore.getState().lastCommittedSeq !== cancelSeq; step++) {
          await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
            await flushMicrotasks(30);
          });
        }
        manualHold?.remove();
        expect(useGameStore.getState().lastCommittedSeq, "the cancel commits at its zero-duration step").toBe(cancelSeq);
        expect(isDispatchIdle(), "the cancel dispatch settled").toBe(true);
        expect(targetsIllegalHoldFor(BOLT), "Bolt's hold stays ended").toBeUndefined();
        expect(getTargetsIllegalCuesSnapshot(), "no all-targets-illegal cue remains").toEqual([]);
        expect(greyRow(BOLT), "Bolt's grey card does not return").toBeNull();
        expect(launchesFor(BOLT), "Bolt's flight did not launch again on the cancel commit").toEqual([
          { objectId: BOLT, mode: "resolve-spell" },
        ]);
        expect(launchesFor(UNSUMMON).filter((launch) => launch.mode === "stack-transfer"),
          "the cancelled card's return launches at its commit").toEqual([
          { objectId: UNSUMMON, mode: "stack-transfer" },
        ]);
        expect(flightVeilAt(useAnimationStore.getState(), UNSUMMON, "Hand"))
          .toMatchObject({ kind: "cancelled-cast-return" });
        expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).not.toBeNull();

        const handCard = view.container.querySelector<HTMLElement>(
          `[data-hand-card][data-object-id="${UNSUMMON}"]`,
        );
        expect(handCard, "the returned Unsummon card is in the real hand").not.toBeNull();
        if (handCard) attachHandCardRects(handCard);

        await advanceFrames(90);
        expect(launchesFor(BOLT), "Bolt launched exactly once through the whole sequence").toEqual([
          { objectId: BOLT, mode: "resolve-spell" },
        ]);
        expect(launchesFor(UNSUMMON).filter((launch) => launch.mode === "stack-transfer"),
          "Unsummon returned exactly once through the whole sequence").toEqual([
          { objectId: UNSUMMON, mode: "stack-transfer" },
        ]);
        // A frame request is a leak only if it keeps coming: 30 more frames
        // finish any finite tail and leave only a persistent loop.
        await advanceFrames(30);
        expectNothingLeftFor(recorder, BOLT, UNSUMMON);
      } finally {
        await finishRuns([cancelRun]);
      }
    } finally {
      manualHold?.remove();
      await finishRuns([castRun]);
      view.unmount();
    }
  });

  it.each([
    { drawn: true, unsummon: "returns the cancelled Unsummon on its own flight" },
    { drawn: false, unsummon: "skips the return of an Unsummon that was never drawn" },
  ])("keeps Bolt's hold, waiting flight and veil through the opponent's announcement and cancellation, and $unsummon", async ({ drawn }) => {
    const { view, startedAt } = await startBoltFailure("opponent");
    const { afterPriorityPass, afterOpponentAnnounce, afterOpponentCancel } = states();
    let announceRun: Promise<void> | undefined;
    let cancelRun: Promise<void> | undefined;
    let heldCopy: HTMLElement | undefined;
    const opponentHand = mountOpponentHand();
    const returns = () => launchesFor(UNSUMMON).filter((launch) => launch.mode === "stack-transfer");
    const expectUnsummonReturn = (when: string) => {
      expect(returns(), `Unsummon's return ${when}`).toEqual(drawn
        ? [{ objectId: UNSUMMON, mode: "stack-transfer" }] : []);
      expect(document.querySelectorAll('[data-board-card-flight="stack-transfer"]'), `Unsummon's flight ${when}`)
        .toHaveLength(drawn ? 1 : 0);
      expect(flightVeilCovers(useAnimationStore.getState(), UNSUMMON), `Unsummon's own veil ${when}`).toBe(drawn);
    };
    try {
      // CR 117.3d: seat 0 passes priority to seat 1 so the opponent may cast.
      // This remote update changes no stack and does not run the local hold ending.
      await act(async () => {
        await processRemoteUpdate(
          { state: afterPriorityPass, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() },
          [priorityPassed],
          [],
        );
      });
      expect(isDispatchIdle(), "the priority pass settled").toBe(true);
      expect(targetsIllegalHoldFor(BOLT), "the remote priority pass did not end Bolt's hold").toBeDefined();
      expect(greyRow(BOLT), "Bolt's grey card is still up").not.toBeNull();

      const expectBoltStillHeld = (after: string) => {
        expect(performance.now(), `${after} is on the board before Bolt's hold ends`).toBeLessThan(startedAt + 450);
        expect(targetsIllegalHoldFor(BOLT), `${after} did not end Bolt's hold`).toBeDefined();
        expect(greyFilter(BOLT), `${after} left Bolt's card grey`).toBe("grayscale(1) brightness(0.72)");
        expect(launchesFor(BOLT), `Bolt's flight still waits after ${after}`).toEqual([]);
        expect(flightVeilCovers(useAnimationStore.getState(), BOLT), `Bolt's veil is held after ${after}`).toBe(true);
      };
      const commitDuringHold = async (seq: number) => {
        while (useGameStore.getState().lastCommittedSeq !== seq && performance.now() < startedAt + 449) {
          await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
            await flushMicrotasks(30);
          });
        }
        expect(useGameStore.getState().lastCommittedSeq).toBe(seq);
      };

      // The opponent announces Unsummon and takes it back, both on the board
      // while Bolt's card is still held.
      const announceSeq = nextSnapshotSeq();
      await act(async () => {
        announceRun = processRemoteUpdate(
          { state: afterOpponentAnnounce, legalResult: buildLegalActionsResult(), seq: announceSeq },
          [announced],
          [],
        );
        await flushMicrotasks(30);
      });
      await commitDuringHold(announceSeq);
      expect(useGameStore.getState().gameState?.stack.map((entry) => entry.id)).toEqual([UNSUMMON]);
      expectBoltStillHeld("the opponent's announcement");
      expect(returns(), "nothing returns before the cancellation").toEqual([]);
      // The copy that waits in the stack slot. Behind its incoming cast flight
      // it is mounted but hidden, so the viewer never saw it.
      heldCopy = mountPendingCastHold();
      if (!drawn) heldCopy.style.visibility = "hidden";
      expect(drawnPendingCastHold(UNSUMMON) !== null, "whether Unsummon was drawn").toBe(drawn);

      const cancelSeq = nextSnapshotSeq();
      await act(async () => {
        cancelRun = processRemoteUpdate(
          { state: afterOpponentCancel, legalResult: buildLegalActionsResult(), seq: cancelSeq },
          [cancelled(1)],
          [],
        );
        await flushMicrotasks(30);
      });
      await commitDuringHold(cancelSeq);
      expect(useGameStore.getState().gameState?.stack).toEqual([]);
      heldCopy.remove();
      expectBoltStillHeld("the opponent's cancellation");
      expectUnsummonReturn("at the cancellation");

      // Bolt's hold runs its full 450 ms: still live at 449 ms.
      const toEnd = startedAt + 449 - performance.now();
      if (toEnd > 0) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(toEnd);
          await flushMicrotasks(20);
        });
      }
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold is still live at 449 ms").toBeDefined();
      expect(greyRow(BOLT), "Bolt's grey card is still up at 449 ms").not.toBeNull();
      expect(greyFilter(BOLT)).toBe("grayscale(1) brightness(0.72)");
      expect(launchesFor(BOLT), "Bolt's flight is still waiting at 449 ms").toEqual([]);
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's veil is still held at 449 ms").toBe(true);

      // At 450 ms the hold ends naturally: the grey card leaves, the waiting
      // flight launches once and takes its own veil.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(Math.max(1, startedAt + 450 - performance.now()));
        await flushMicrotasks(30);
      });
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold ends at its natural 450 ms").toBeUndefined();
      expect(getTargetsIllegalCuesSnapshot(), "Bolt's cue clears at its natural end").toEqual([]);
      expect(greyRow(BOLT), "Bolt's grey card leaves at its natural end").toBeNull();
      expect(launchesFor(BOLT), "Bolt's waiting flight launches once at its hold's natural end").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).not.toBeNull();
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT), "Bolt's flight holds its own veil").toBe(true);
      expectUnsummonReturn("when Bolt's hold ends");

      expect(isDispatchIdle(), "both remote updates settled").toBe(true);
      expect(useGameStore.getState().gameState?.stack, "the stack is empty after the cancellation").toEqual([]);
      expect(useGameStore.getState().gameState?.pending_cast, "no pending cast remains").toBeUndefined();
      expect(useGameStore.getState().gameState?.objects[String(UNSUMMON)]).toMatchObject({
        name: HIDDEN_CARD_NAME,
        face_down: true,
        display_visible_to_viewer: false,
        owner: 1,
        zone: "Hand",
      });
      expect(document.querySelector(`[data-hand-card][data-object-id="${UNSUMMON}"]`),
        "the opponent's card is not in the viewer's own hand").toBeNull();
      expect(targetsIllegalHoldFor(BOLT), "Bolt's hold stays ended").toBeUndefined();
      expect(getTargetsIllegalCuesSnapshot(), "no all-targets-illegal cue remains").toEqual([]);
      expect(launchesFor(BOLT), "Bolt launched once at its hold end and never again").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      await advanceFrames(90);
      expect(launchesFor(BOLT), "Bolt launched exactly once through the whole sequence").toEqual([
        { objectId: BOLT, mode: "resolve-spell" },
      ]);
      // A frame request is a leak only if it keeps coming: 30 more frames
      // finish any finite tail and leave only a persistent loop.
      await advanceFrames(30);
      expect(returns(), "Unsummon returned at most once through the whole sequence").toHaveLength(drawn ? 1 : 0);
      expectNothingLeftFor(recorder, BOLT, UNSUMMON);
    } finally {
      heldCopy?.remove();
      opponentHand.remove();
      await finishRuns([announceRun, cancelRun]);
      view.unmount();
    }
  });
});

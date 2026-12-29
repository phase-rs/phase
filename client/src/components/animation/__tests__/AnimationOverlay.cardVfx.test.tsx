import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import type { RefObject } from "react";
import { Scene, Texture } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  type AiActionProposal, type AiProposalSubmission, type EngineAdapter, type EngineSnapshot,
  type GameAction, type GameEvent, type GameObject, type GameState, nextSnapshotSeq,
} from "../../../adapter/types.ts";
import type { InteractionId } from "../../../adapter/generated/interaction/index.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { arrivalSummarySurface, capturePositionSnapshot } from "../cardVfx/cardAnchors.ts";
import { dispatchAction, dispatchInteraction } from "../../../game/dispatch.ts";
import { discardPresentationTail } from "../../../animation/presentationTail.ts";
import { isAutomaticPassHeld } from "../../../game/automaticPassHold.ts";
import { cancelDrawFlights, director } from "../../../animation/director.ts";
import { QUIET_REMOVAL_BOX_MS, QUIET_REMOVAL_FLIGHT_MS } from "../../../animation/quietRemoval.ts";
import {
  type AnimationEvent,
  type AnimationStep,
  CARD_SLAM_FLIGHT_MS,
  GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
} from "../../../animation/types.ts";
import { takeCardLanding } from "../../../animation/cardLanding.ts";
import { rememberReleaseFromElement } from "../../../animation/releaseOrigin.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useStillPendingCast } from "../../../hooks/useStillPendingCast.ts";
import * as printings from "../../../services/scryfall.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildManaPaymentWaitingFor, buildPendingCast, buildPriorityWaitingFor, buildStackEntry, gameStateFactory, targetSelectionWaitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { readIntegrationCards } from "../../../test/helpers/integrationCards.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import { CardRevealBurst } from "../CardRevealBurst.tsx";
import { CARD_KNOCKBACK_MS } from "../CardSlamAnimation.tsx";
import { CastArcAnimation } from "../CastArcAnimation.tsx";
import { COUNTER_RIPPLE_MS, COUNTER_WASH_MS } from "../cardVfx/cardFlightSpecs.ts";
import {
  BOARD_CAST_MS,
  BOARD_LAND_PRESS_MS,
  BOARD_LAND_PRESS_PEAK_MS,
  boardFlightMs,
} from "../../../animation/boardMotion.ts";
import { createCardFlight, restingState } from "../cardVfx/cardFlight.ts";
import type { EffectHost } from "../cardVfx/cardVfxScene.ts";
import type { CardVfxSpec } from "../cardVfx/cardVfxSpecs.ts";
import type { CardVfxLayerHandle } from "../cardVfx/CardVfxLayer.tsx";
import type { ParticleCanvasHandle } from "../ParticleCanvas.tsx";
import { QuietRemovalAnimation } from "../QuietRemovalAnimation.tsx";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { groupByName } from "../../../viewmodel/battlefieldProps.ts";
import { BattlefieldZoneOverflow } from "../../board/BattlefieldZoneOverflow.tsx";

const layer = vi.hoisted(() => ({
  supported: undefined as boolean | undefined,
  present: vi.fn<(spec: CardVfxSpec, classic: () => void, onImpact?: () => void) => void>(),
}));

vi.mock("../cardVfx/CardVfxLayer.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../cardVfx/CardVfxLayer.tsx")>();
  const { createElement, forwardRef, useImperativeHandle } = await import("react");
  return {
    ...actual,
    cardVfxSupported: () => layer.supported ?? actual.cardVfxSupported(),
    CardVfxLayer: forwardRef<CardVfxLayerHandle>((_props, ref) => {
      useImperativeHandle(ref, () => ({ present: layer.present }));
      return createElement("canvas", { "data-card-vfx": "" });
    }),
  };
});

const classic = vi.hoisted(() => ({ render: false }));
vi.mock("../CastArcAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../CastArcAnimation.tsx")>();
  const { createElement } = await import("react");
  return {
    ...actual,
    CastArcAnimation: vi.fn((props: Parameters<typeof actual.CastArcAnimation>[0]) =>
      classic.render ? createElement(actual.CastArcAnimation, props) : null),
  };
});
vi.mock("../CardRevealBurst.tsx", () => ({ CardRevealBurst: vi.fn(() => null) }));
vi.mock("../QuietRemovalAnimation.tsx", async (importOriginal) => {
  const actual = await importOriginal<{ QuietRemovalAnimation: typeof QuietRemovalAnimation }>();
  return { QuietRemovalAnimation: vi.fn(actual.QuietRemovalAnimation) };
});

const motion = vi.hoisted(() => ({ reduced: false }));

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

const particles = vi.hoisted(() => ({
  explosion: vi.fn(),
  projectile: vi.fn(),
  damageFlash: vi.fn(),
  playerDamage: vi.fn(),
  healEffect: vi.fn(),
  summonBurst: vi.fn(),
  blockClash: vi.fn(),
  attackBurst: vi.fn(),
  slamImpact: vi.fn(),
  forgeStrike: vi.fn(),
  forgeHeat: vi.fn(),
  damageFlurry: vi.fn(),
}) satisfies ParticleCanvasHandle);

vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef, useImperativeHandle } = await import("react");
  return {
    ParticleCanvas: forwardRef<ParticleCanvasHandle>((_props, ref) => {
      useImperativeHandle(ref, () => particles);
      return null;
    }),
  };
});

const X = 7;
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const elves = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
// Colossal Dreadmaw — 6/6 Dinosaur with trample for {4}{G}{G}.
const dreadmaw = gameObjectFactory.withId(X).named("Colossal Dreadmaw").creature(6, 6);

function stateWith(object: GameObject): GameState {
  return buildGameState({ objects: buildObjectMap({ ...object, display_visible_to_viewer: true }) });
}

function seed(
  event: AnimationStep["effects"][number]["event"], pre: GameObject, post: GameObject,
  steps?: (before: GameState, after: GameState) => AnimationStep[],
) {
  currentSnapshot.set(X, new DOMRect(40, 600, 63, 88));
  const before = stateWith(pre), after = stateWith(post);
  act(() => {
    useGameStore.setState({ gameState: before });
    useAnimationStore.getState().setAnimationNewState(after);
    useAnimationStore.getState().enqueueSteps(steps?.(before, after) ?? [{ effects: [{ event, duration: 500 }], duration: 500 }], 1);
  });
}

const spellCast = { type: "SpellCast", data: { card_id: X, controller: 0, object_id: X } } as const;

function seedCast() {
  seed(spellCast, elves.inHand().build(), elves.params({ zone: "Stack" }).build());
}

function seedResolve(card: typeof elves, manaValue: number) {
  const before = card.params({ zone: "Stack", incarnation: 3 }).build();
  const after: GameObject = card.onBattlefield().params({ incarnation: 4 }).build();
  const event = { type: "ZoneChanged", data: {
    object_id: X, from: "Stack", to: "Battlefield", record: { entered_incarnation: 4 },
  } } as const;
  seed(event, before, after);
  const animated = useAnimationStore.getState().animationNewState!;
  useAnimationStore.getState().setAnimationNewState({ ...animated, derived: { mana_values: { [X]: manaValue } } });
  return event;
}

function landingSurface() {
  const surface = document.createElement("div");
  Object.defineProperty(surface, "offsetWidth", { configurable: true, value: 63 });
  Object.defineProperty(surface, "offsetHeight", { configurable: true, value: 88 });
  surface.getBoundingClientRect = () => new DOMRect(330, 180, 63, 88);
  return surface;
}

function renderOverlay() {
  return render(<AnimationOverlay containerRef={containerRef} />);
}

function castArcs() {
  return vi.mocked(CastArcAnimation).mock.calls.map(([props]) => props);
}

function commitPresentedState(events: GameEvent[] = [spellCast], seq = 1) {
  const state = useAnimationStore.getState().animationNewState!;
  act(() => useGameStore.getState().commitEngineSnapshot(
    { state, seq, legalResult: buildLegalActionsResult() },
    { events, presentedEvents: events },
  ));
}

const ARRIVAL_HOST = 0;
const ARRIVAL_AI = 1;
const ARRIVAL_TURN = 4;
const arrivalTurn = gameStateFactory.activePlayer(ARRIVAL_AI).onTurn(ARRIVAL_TURN)
  .params({ priority_passing_modes: { [ARRIVAL_HOST]: "FullControl" } });
const arrivalForest = gameObjectFactory.named("Forest").land().ownedBy(ARRIVAL_HOST).params({
  card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  printed_ref: { oracle_id: "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6", face_name: "Forest" },
  display_visible_to_viewer: true,
});

/** Publish the host's resolved choice. A direct reply returns there; an advanced
 * one first publishes the AI's own pass, then replies with the host's events
 * marked advanced. */
function arrivalTranscript(
  pre: GameState, choice: GameAction,
  board: Pick<GameState, "objects" | "battlefield" | "players">, events: GameEvent[],
  route: "advanced" | "direct" = "advanced",
) {
  const pass = { type: "PassPriority" } satisfies GameAction;
  const passProposal: AiActionProposal = {
    token: "arrival-follow-up", actor: ARRIVAL_AI, semanticOwner: ARRIVAL_AI, action: pass,
  };
  const snapshot = (state: GameState, actions: GameAction[]): EngineSnapshot => ({
    state, legalResult: buildLegalActionsResult({ actions }), seq: nextSnapshotSeq(),
  });
  let published = snapshot(pre, [choice]);
  const resolved: GameState = {
    ...pre, ...board,
    resolving_stack_entry: undefined,
    priority_player: ARRIVAL_AI,
    priority_pass_count: 0,
    waiting_for: buildPriorityWaitingFor({ data: { player: ARRIVAL_AI } }),
  };
  const afterChoice = snapshot(resolved, [pass]);
  const post: GameState = {
    ...resolved,
    priority_player: ARRIVAL_HOST,
    priority_pass_count: 1,
    waiting_for: buildPriorityWaitingFor({ data: { player: ARRIVAL_HOST } }),
  };
  const afterPass = snapshot(post, [pass]);
  const submitAiActionProposal = vi.fn((proposal: AiActionProposal): AiProposalSubmission => {
    if (published !== afterChoice || proposal.actor !== ARRIVAL_AI || proposal.semanticOwner !== ARRIVAL_AI
      || proposal.token !== passProposal.token || proposal.action.type !== "PassPriority") {
      return { status: "stale", reason: "expected the AI's pass on the resolved choice board" };
    }
    return { status: "applied", result: { events: [{ type: "PriorityPassed", data: { player_id: ARRIVAL_HOST } }] } };
  });
  const submitAction = vi.fn<EngineAdapter["submitAction"]>(async (action, actor) => {
    expect(published.state).toBe(pre);
    expect(actor).toBe(pre.priority_player);
    expect(action).toEqual(choice);
    published = afterChoice;
    if (route === "direct") return { events };
    const followUp = await submitAiActionProposal(passProposal);
    if (followUp.status !== "applied") throw new Error("arrival transcript did not apply the AI's pass");
    published = afterPass;
    return { events, delivery: "advanced" };
  });
  const adapter = buildEngineAdapterMock(pre, {
    submitAction, submitAiActionProposal,
    getState: async () => published.state,
    getLegalActions: async () => published.legalResult,
    getSnapshot: async () => published,
  });
  const settled = route === "direct" ? afterChoice : afterPass;
  const expectSettled = () => {
    expect(useGameStore.getState().lastCommittedSeq).toBe(settled.seq);
    if (route === "direct") {
      expect(submitAiActionProposal).not.toHaveBeenCalled();
      return;
    }
    expect(submitAction).toHaveBeenCalledBefore(submitAiActionProposal);
    expect(submitAiActionProposal).toHaveBeenCalledExactlyOnceWith(passProposal);
  };
  return { pre, post: settled.state, seq: settled.seq, adapter, submitAction, expectSettled };
}

/** Wilds has already been sacrificed and its ability popped to resolve. */
function evolvingWildsArrival(route: "advanced" | "direct" = "advanced") {
  const wildsId = X + 1;
  const abilityId = X + 2;
  const forest = arrivalForest.withId(X);
  const libraryForest = forest.inLibrary().params({ incarnation: 1 }).build();
  const sacrificedWilds = gameObjectFactory.withId(wildsId).named("Evolving Wilds").land()
    .ownedBy(ARRIVAL_HOST).inGraveyard().params({
      incarnation: 2, display_visible_to_viewer: true,
      printed_ref: { oracle_id: "a75445d3-1303-4bb5-89ad-26ea93fecd48", face_name: "Evolving Wilds" },
    }).build();
  const arrivedForest = forest.onBattlefield().tapped().params({
    incarnation: 2, entered_battlefield_turn: ARRIVAL_TURN,
  }).build();
  const pre = arrivalTurn
    .withPlayers({ id: ARRIVAL_HOST, library: [X], graveyard: [wildsId] }, ARRIVAL_AI)
    .withObjects(libraryForest, sacrificedWilds)
    .params({
      priority_player: ARRIVAL_HOST,
      next_object_id: abilityId + 1,
      resolving_stack_entry: buildStackEntry({
        id: abilityId, source_id: wildsId, controller: ARRIVAL_HOST,
        kind: { type: "ActivatedAbility", data: {
          source_id: wildsId, ability: { targets: [], announced_source_incarnation: 1 },
        } },
      }),
    })
    .searchChoice({
      player: ARRIVAL_HOST, cards: [X], count: 1, reveal: false,
      allows_partial_find: true, constraint: { type: "None" }, ordering_hint: "Unordered",
    }).build();
  const selection = { type: "SelectCards", data: { cards: [X] } } satisfies GameAction;
  const transcript = arrivalTranscript(pre, selection, {
    objects: buildObjectMap(arrivedForest, sacrificedWilds),
    battlefield: [X],
    players: pre.players.map((player) => player.id === ARRIVAL_HOST ? { ...player, library: [] } : player),
  }, [
    { type: "ZoneChanged", data: {
      object_id: X, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } },
    { type: "PlayerPerformedAction", data: { player_id: ARRIVAL_HOST, action: "ShuffledLibrary" } },
  ], route);
  return { ...transcript, selection };
}

function mountAnchor(container: HTMLElement, attr: string, value: number, left: number, top: number) {
  const surface = document.createElement("div");
  surface.setAttribute(attr, String(value));
  Object.defineProperty(surface, "offsetWidth", { value: 40 });
  Object.defineProperty(surface, "offsetHeight", { value: 56 });
  surface.getBoundingClientRect = () => new DOMRect(left, top, 40, 56);
  container.appendChild(surface);
  return surface;
}

/** The real collapsed Lands launcher inside the opponent rows scrollport shape. */
function mountOpponentLandsSummary(lands: readonly GameObject[], scrollerBox: DOMRect, summaryBox: DOMRect) {
  const groups = groupByName([...lands], undefined, undefined, undefined, false);
  expect(groups.flatMap((group) => group.ids)).toEqual([X]);
  const row = render(
    <div data-opponent-rows-scroller data-opponent-rows className="min-h-0 overflow-y-auto overscroll-contain">
      <div className="flex flex-col gap-2">
        <div className="flex min-h-0 min-w-0 items-stretch justify-between gap-2">
          <div className="z-10 flex flex-1 gap-2">
            <BattlefieldZoneOverflow groups={groups} zone="lands" side="left" />
          </div>
        </div>
      </div>
    </div>,
  );
  const scroller = row.container.querySelector<HTMLElement>("[data-opponent-rows-scroller]")!;
  Object.defineProperties(scroller, {
    offsetWidth: { configurable: true, value: scrollerBox.width },
    offsetHeight: { configurable: true, value: scrollerBox.height },
    clientWidth: { configurable: true, value: scrollerBox.width },
    clientHeight: { configurable: true, value: scrollerBox.height },
  });
  scroller.getBoundingClientRect = () => scrollerBox;
  const summary = scroller.querySelector<HTMLElement>(`[data-zone-summary] > button[data-grouped-ids~="${X}"]`);
  if (!summary) throw new Error("expected the real Lands launcher");
  expect(summary.dataset.groupedIds?.split(" ")).toEqual([String(X)]);
  expect(scroller.querySelector(`[data-permanent-card="${X}"]`)).toBeNull();
  Object.defineProperties(summary, {
    offsetWidth: { configurable: true, value: summaryBox.width },
    offsetHeight: { configurable: true, value: summaryBox.height },
  });
  summary.getBoundingClientRect = () => summaryBox;
  return { row, scroller, summary };
}

/** Draw from the old aim before changing layout, then follow CardVfxScene's
 *  natural release: only a false update disposes the flight. */
function releaseFlightThroughCardFlight(spec: CardVfxSpec | undefined, replaceSurface: () => void): void {
  if (spec?.kind !== "flight" || !spec.board) throw new Error("expected a committed board flight");
  const board = spec.board;
  const host: EffectHost = {
    scene: new Scene(),
    backTexture: new Texture(),
    placeholderTexture: new Texture(),
    canvasOrigin: () => new DOMRect(0, 0, 10000, 10000),
  };
  const flight = createCardFlight(host, {
    objectId: spec.objectId,
    route: spec.route,
    from: restingState(board.from, "none", false),
    front: null,
    back: host.backTexture,
    flip: "none",
    pace: spec.pace,
    delayMs: 0,
    wash: null,
    rest: null,
    tier: "reduced",
    board,
    aim: () => {
      const pose = board.aim();
      return pose ? { kind: "provisional", el: null, pose } : { kind: "hold" };
    },
    committed: () => true,
    onRelease: (reason) => {
      if (reason === "land") board.complete();
    },
  });
  const now = Math.max(performance.now(), board.timing?.leaveAtMs ?? 0);
  let disposed = false;
  try {
    expect(document.querySelector("[data-board-card-still]")).not.toBeNull();
    expect(board.aim()).not.toBeNull();
    act(() => { expect(flight.update(now)).toBe(true); });
    expect(document.querySelector("[data-board-card-still]")).toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), spec.objectId, "Battlefield")).toBe(true);

    act(replaceSurface);
    expect(board.signal.aborted).toBe(false);
    act(() => {
      expect(flight.update(now + 16)).toBe(false);
      flight.dispose(false);
      disposed = true;
    });
    expect(flightVeilCovers(useAnimationStore.getState(), spec.objectId, "Battlefield")).toBe(false);
  } finally {
    if (!disposed) act(() => flight.dispose(true));
    host.backTexture?.dispose();
    host.placeholderTexture.dispose();
  }
}

function pendingCastState(pre: GameObject): GameState {
  return {
    ...stateWith(pre),
    stack: [buildStackEntry({ id: X, source_id: X })],
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: X }),
    waiting_for: buildManaPaymentWaitingFor(),
    derived: {
      stack_entry_details: {
        [X]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
      },
    },
  };
}

const overlayCanvas = () => document.querySelector("canvas[data-card-vfx]");

beforeEach(() => {
  currentSnapshot.clear();
  motion.reduced = false;
  classic.render = false;
  useGameStore.setState({ lastCommittedSeq: 0 });
  layer.supported = undefined;
  usePreferencesStore.setState({
    cardAnimationStyle: "webgl",
    vfxQuality: "full",
    stackDockSide: "right",
    animationSpeedMultiplier: 1,
    battlefieldCardDisplay: "art_crop",
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().setCardVfxReady(false);
  layer.present.mockReset();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  currentSnapshot.clear();
  vi.clearAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("activation copy", () => {
  const ENTRY = 70;
  // Shivan Dragon: {4}{R}{R} 5/5 flying, "{R}: This creature gets +1/+0 until end of turn."
  const dragon = gameObjectFactory.withId(X).named("Shivan Dragon").creature(5, 5).withCost(["Red", "Red"], 4)
    .params({ keywords: ["Flying"], base_keywords: ["Flying"] });
  const activated: GameEvent = { type: "AbilityActivated", data: { player_id: 0, source_id: X, kind: "Normal", stack_entry: ENTRY } };
  const withStack = (onStack: boolean): GameState => ({
    ...stateWith(dragon.onBattlefield().build()),
    stack: onStack ? [buildStackEntry({
      id: ENTRY, source_id: X, controller: 0,
      kind: { type: "ActivatedAbility", data: { source_id: X, ability: { targets: [] } } },
    })] : [],
  });
  const veiled = () => flightVeilCovers(useAnimationStore.getState(), ENTRY, "Stack");

  /** The copy after its commit, still in flight. */
  function fly() {
    // The arc itself is mocked away, so nothing but the overlay can end it.
    const { container } = render(<div />);
    mountAnchor(container, "data-permanent-card", X, 200, 300);
    act(() => {
      useGameStore.setState({ gameState: withStack(false) });
      useAnimationStore.getState().setAnimationNewState(withStack(true));
      useAnimationStore.getState().enqueueSteps(normalizeEvents([activated]), 1);
    });
    renderOverlay();
    commitPresentedState([activated]);
  }

  it("stays Classic under the New style, and keeps flying while its entry is on the stack", () => {
    layer.supported = true;
    fly();
    expect(castArcs().at(-1)).toMatchObject({ mode: "activation-copy", board: { objectId: ENTRY, imageSize: "art_crop" } });
    expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
    act(() => useGameStore.setState({ gameState: withStack(true), lastCommittedSeq: 2 }));
    expect(veiled()).toBe(true);
    expect(isAutomaticPassHeld()).toBe(true);
    act(() => castArcs().at(-1)!.onComplete());
    expect(veiled()).toBe(false);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it.each<[string, () => void]>([
    ["its entry leaves the stack", () => useGameStore.setState({ gameState: withStack(false), lastCommittedSeq: 2 })],
    ["the player undoes it", () => useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }))],
    ["another game starts", () => useGameStore.setState((s) => ({ gameSessionGeneration: s.gameSessionGeneration + 1 }))],
    ["the animation is skipped", () => director.skip("all")],
    ["the overlay goes away", () => cleanup()],
  ])("removes the copy, shows the entry and lets the game pass on when %s", (_, interrupt) => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    // The real arc, so that a copy left behind is seen.
    classic.render = true;
    const copy = () => document.querySelector('[data-board-card-flight="activation-copy"]');
    fly();
    expect(copy()).not.toBeNull();
    expect(veiled()).toBe(true);
    expect(isAutomaticPassHeld()).toBe(true);
    act(interrupt);
    expect(copy()).toBeNull();
    expect(veiled()).toBe(false);
    expect(isAutomaticPassHeld()).toBe(false);
  });
});

describe("commit-owned cast and arrival", () => {
  // Llanowar Elves — “{T}: Add {G}.”
  it.each(["classic", "webgl"] as const)("uses the applied stack commit, not the offered effect (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style, animationSpeedMultiplier: 1.5 });
    layer.supported = true;
    seedCast();
    renderOverlay();

    expect(castArcs()).toEqual([]);
    expect(layer.present).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    commitPresentedState();
    if (style === "webgl") {
      expect(castArcs()).toEqual([]);
      const offered = layer.present.mock.calls[0]?.[0];
      expect(offered).toMatchObject({ kind: "flight", objectId: X, snapshotSeq: 1, pace: 1.5, board: { mode: "cast" } });
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
      if (offered?.kind === "flight") act(() => offered.board?.complete());
    } else {
      expect(layer.present).not.toHaveBeenCalled();
      const arc = castArcs().at(-1);
      expect(arc).toMatchObject({ mode: "cast", timeScale: 1.5, board: { objectId: X, snapshotSeq: 1 } });
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
      act(() => arc?.onComplete());
    }
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("hands the same committed cast pose to Classic exactly once if WebGL declines", () => {
    layer.supported = true;
    seedCast();
    renderOverlay();
    commitPresentedState();
    expect(castArcs()).toEqual([]);
    const call = layer.present.mock.calls[0];
    expect(call?.[0].kind).toBe("flight");
    act(() => { call?.[1](); call?.[1](); });
    expect(castArcs()).toEqual([expect.objectContaining({
      mode: "cast", board: expect.objectContaining({ from: expect.objectContaining({ x: 71.5, y: 644 }) }),
    })]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);
    act(() => castArcs()[0]?.onComplete());
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("does not offer another cast when payment completes an announced Llanowar Elves", () => {
    const pre = elves.inHand().build();
    const announcement = { type: "StackPushed", data: { object_id: X } } as const;
    layer.supported = true;
    seed(announcement, pre, pre);
    const pending = pendingCastState(pre);
    useAnimationStore.getState().setAnimationNewState(pending);
    renderOverlay();
    commitPresentedState([announcement]);
    const offer = layer.present.mock.calls[0]?.[0];
    expect(offer).toMatchObject({ snapshotSeq: 1, board: { mode: "cast" } });
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toHaveStyle({ visibility: "hidden" });
    if (offer?.kind === "flight") act(() => offer.board?.complete());
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).not.toHaveStyle({ visibility: "hidden" });

    const spell = { ...stateWith(elves.params({ zone: "Stack" }).build()), stack: pending.stack };
    act(() => {
      const animation = useAnimationStore.getState();
      animation.advanceStep();
      animation.setAnimationNewState(spell);
      animation.enqueueSteps([{ effects: [{ event: spellCast, duration: 0 }], duration: 0 }], 2);
    });
    commitPresentedState([spellCast], 2);
    expect(layer.present).toHaveBeenCalledTimes(1);
    expect(castArcs()).toEqual([]);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it.each(["Hand", "Stack"] as const)("offers WebGL for a %s landing only after the stamped mount", (from) => {
    // Forest — “{T}: Add {G}.”; Llanowar Elves — “{T}: Add {G}.”
    const card = from === "Hand" ? gameObjectFactory.withId(X).named("Forest") : elves;
    layer.supported = true;
    const event = { type: "ZoneChanged", data: { object_id: X, from, to: "Battlefield", record: { entered_incarnation: 4 } } } as const;
    seed(event, card.params({ zone: from, incarnation: 3 }).build(), card.onBattlefield().params({ incarnation: 4 }).build());
    const { container } = render(<div />);
    // The stack entry must be mounted when the overlay presents the step: it has no fallback pose.
    if (from === "Stack") mountAnchor(container, "data-stack-entry", X, 40, 270);
    renderOverlay();
    const surface = document.createElement("div");
    Object.defineProperty(surface, "offsetWidth", { value: 40 });
    Object.defineProperty(surface, "offsetHeight", { value: 56 });
    surface.getBoundingClientRect = () => new DOMRect(250, 200, 40, 56);
    container.appendChild(surface);
    commitPresentedState([event]);
    const generation = useGameStore.getState().gameSessionGeneration;
    act(() => takeCardLanding(X, 3, generation, 1, surface));
    expect(layer.present).not.toHaveBeenCalled();
    act(() => takeCardLanding(X, 4, generation, 1, surface));
    const offer = layer.present.mock.calls[0]?.[0];
    expect(offer).toMatchObject({ route: { from, to: "Battlefield" }, board: { mode: "resolve-permanent" } });
    expect(castArcs()).toEqual([]);
    // The landing veil covers the card during the flight and is gone at landing.
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, from)).toBe(true);
    if (offer?.kind === "flight") act(() => offer.board?.complete());
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, from)).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("never raises WebGL landing dust for a Classic or reduced-motion arrival", () => {
    // Classic: no WebGL layer is mounted, so the DOM landing press carries the mana band.
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    layer.supported = true;
    const classicEvent = seedResolve(dreadmaw, 6);
    const classicView = render(<div />);
    renderOverlay();
    const classicSurface = landingSurface();
    const animate = vi.fn((_frames: Keyframe[], _options?: KeyframeAnimationOptions) => ({
      cancel: vi.fn(),
      finished: Promise.resolve(),
    }));
    Object.defineProperty(classicSurface, "animate", { configurable: true, value: animate });
    classicView.container.appendChild(classicSurface);
    commitPresentedState([classicEvent]);
    const classicGeneration = useGameStore.getState().gameSessionGeneration;
    act(() => takeCardLanding(X, 4, classicGeneration, 1, classicSurface));
    expect(layer.present).not.toHaveBeenCalled();
    expect(overlayCanvas()).toBeNull();
    expect(castArcs()).toEqual([]);
    expect(animate).toHaveBeenCalledTimes(1);
    const [frames, timing] = animate.mock.calls[0]!;
    expect(frames).toEqual([
      { scale: "1 1" },
      { scale: "1.04 0.93", offset: BOARD_LAND_PRESS_PEAK_MS / BOARD_LAND_PRESS_MS },
      { scale: "1 1" },
    ]);
    expect(timing).toEqual({ duration: BOARD_LAND_PRESS_MS, easing: "linear" });
    act(() => discardPresentationTail(1));
    cleanup();

    // Reduced motion: no layer and no travel; the still highlight carries the arrival.
    vi.useFakeTimers();
    motion.reduced = true;
    usePreferencesStore.setState({ cardAnimationStyle: "webgl" });
    useAnimationStore.getState().clearQueue();
    useGameStore.getState().reset();
    const reducedEvent = seedResolve(dreadmaw, 6);
    const reducedView = render(<div />);
    renderOverlay();
    const reducedSurface = landingSurface();
    const reducedAnimate = vi.fn();
    Object.defineProperty(reducedSurface, "animate", { configurable: true, value: reducedAnimate });
    reducedView.container.appendChild(reducedSurface);
    commitPresentedState([reducedEvent]);
    const reducedGeneration = useGameStore.getState().gameSessionGeneration;
    act(() => takeCardLanding(X, 4, reducedGeneration, 1, reducedSurface));
    expect(reducedSurface.querySelector("[data-arrival-flash]")).not.toBeNull();
    expect(reducedAnimate).not.toHaveBeenCalled();
    expect(layer.present).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    expect(overlayCanvas()).toBeNull();
    act(() => discardPresentationTail(1));
  });

  it.each(["minimal", "reduced motion", "speed zero"] as const)("commits without a cast flight at %s", (mode) => {
    if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
    if (mode === "speed zero") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    motion.reduced = mode === "reduced motion";
    layer.supported = true;
    seedCast();
    renderOverlay();
    commitPresentedState();
    expect(castArcs()).toEqual([]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
    expect(overlayCanvas()).toBeNull();
  });

  function mountReleased(): HTMLElement {
    const released = document.createElement("div");
    released.getBoundingClientRect = () => new DOMRect(125, 230, 80, 112);
    Object.defineProperty(released, "offsetWidth", { value: 80 });
    Object.defineProperty(released, "offsetHeight", { value: 112 });
    document.body.appendChild(released);
    return released;
  }

  it("releases the release-origin veil when the document is hidden at cast launch", () => {
    seedCast();
    const released = mountReleased();
    rememberReleaseFromElement(X, released);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    const unveil = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
    try {
      renderOverlay();
      expect(castArcs()).toEqual([]);
      expect(layer.present).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
      expect(unveil).toHaveBeenCalledTimes(1);
      expect(unveil).toHaveBeenCalledWith(X);
    } finally {
      unveil.mockRestore();
      hidden.mockRestore();
      released.remove();
    }
  });

  it("releases the release-origin veil when motion turns off before cast launch", () => {
    useAnimationStore.setState({ pace: 1 });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    seedCast();
    const released = mountReleased();
    rememberReleaseFromElement(X, released);
    const unveil = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
    try {
      renderOverlay();
      expect(castArcs()).toEqual([]);
      expect(layer.present).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
      expect(unveil).toHaveBeenCalledTimes(1);
      expect(unveil).toHaveBeenCalledWith(X);
    } finally {
      unveil.mockRestore();
      released.remove();
    }
  });

  it("does not fly or veil a superseded cast whose object stayed in hand", () => {
    seedCast();
    renderOverlay();
    act(() => useGameStore.setState({ lastCommittedSeq: 2 }));
    expect(castArcs()).toEqual([]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it.each(["classic", "webgl"] as const)("keeps a launched cast flying through the next commit until its card leaves the stack (%s)", (style) => {
    usePreferencesStore.setState({ cardAnimationStyle: style });
    layer.supported = true;
    seedCast();
    renderOverlay();
    commitPresentedState();
    const veiled = () => useAnimationStore.getState().flightVeiledObjectIds.has(X);
    const still = useAnimationStore.getState().animationNewState!;
    const commit = (state: GameState, seq: number) => act(() => useGameStore.getState().commitEngineSnapshot(
      { state, seq, legalResult: buildLegalActionsResult() }, { events: [], presentedEvents: [] },
    ));
    const signal = () => {
      const offered = layer.present.mock.calls[0]?.[0];
      return offered?.kind === "flight" ? offered.board?.signal : undefined;
    };
    expect(veiled()).toBe(true);

    commit({ ...still }, 2);
    expect(veiled()).toBe(true);
    if (style === "webgl") expect(signal()?.aborted).toBe(false);

    commit(stateWith(elves.params({ zone: "Graveyard" }).build()), 3);
    expect(veiled()).toBe(false);
    if (style === "webgl") expect(signal()?.aborted).toBe(true);
  });

  it("does not fly on a history-only commit, even when the sequence and destination both match", () => {
    layer.supported = true;
    seedCast();
    renderOverlay();
    const state = useAnimationStore.getState().animationNewState!;
    act(() => useGameStore.getState().commitEngineSnapshot(
      { state, seq: 1, legalResult: buildLegalActionsResult() }, { events: [spellCast] },
    ));
    expect(useGameStore.getState().gameState).toBe(state);
    expect(useGameStore.getState().eventHistory).toContain(spellCast);
    expect(layer.present).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("never flies an already-popped spell from a neighboring stack entry", () => {
    layer.supported = true;
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Graveyard" } } as const;
    seed(exit, elves.params({ zone: "Stack" }).build(), elves.inGraveyard().build());
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X + 1, 300, 200);
    mountAnchor(container, "data-graveyard-pile", 0, 100, 200);
    renderOverlay();
    commitPresentedState([exit]);
    expect(layer.present).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("launches from the pre-submit graveyard when the pile moves while the pass awaits the reply", async () => {
    const cards = await readIntegrationCards();
    const printedRise = cards["rise of the dark realms"] as {
      name: string;
      mana_cost: Extract<GameObject["mana_cost"], { type: "Cost" }>;
      card_type: GameObject["card_types"];
      keywords: GameObject["keywords"];
      abilities: GameObject["abilities"];
      color_identity: GameObject["color"];
      scryfall_oracle_id: string;
    };
    vi.useFakeTimers();
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const { container } = render(<div />);
    const pile = mountAnchor(container, "data-graveyard-pile", 0, 10, 20);
    const RISE = X + 1;
    const caster = 1;
    const finalPasser = 0;
    const rise = gameObjectFactory.withId(RISE).named(printedRise.name).sorcery().ownedBy(caster)
      .withCost(printedRise.mana_cost.shards, printedRise.mana_cost.generic)
      .colored(...printedRise.color_identity)
      .params({
        card_types: printedRise.card_type,
        keywords: printedRise.keywords,
        base_keywords: printedRise.keywords,
        abilities: printedRise.abilities,
        printed_ref: { oracle_id: printedRise.scryfall_oracle_id, face_name: printedRise.name },
        display_visible_to_viewer: true,
      });
    const base = buildGameState({ active_player: caster, next_object_id: RISE + 1 });
    const pre: GameState = {
      ...base,
      objects: buildObjectMap(
        elves.inGraveyard().params({ incarnation: 1, display_visible_to_viewer: true }).build(),
        rise.params({ zone: "Stack", incarnation: 1 }).build(),
      ),
      stack: [buildStackEntry({
        id: RISE, source_id: RISE, controller: caster,
        kind: { type: "Spell", data: { card_id: RISE, ability: { targets: [] }, actual_mana_spent: 9 } },
      })],
      battlefield: [],
      // The active player cast Rise and already passed; the opponent's pass resolves it.
      priority_pass_count: 1,
      waiting_for: buildPriorityWaitingFor({ data: { player: finalPasser } }),
      priority_player: finalPasser,
      players: base.players.map((player) => player.id === finalPasser ? { ...player, graveyard: [X] } : player),
    };
    const post: GameState = {
      ...base,
      objects: buildObjectMap(
        elves.onBattlefield().controlledBy(caster).params({ incarnation: 2, display_visible_to_viewer: true }).build(),
        rise.inGraveyard().params({ incarnation: 2 }).build(),
      ),
      stack: [],
      battlefield: [X],
      waiting_for: buildPriorityWaitingFor({ data: { player: caster } }),
      priority_player: caster,
      players: base.players.map((player) => player.id === caster ? { ...player, graveyard: [RISE] } : player),
    };
    const arrival = { type: "ZoneChanged", data: {
      object_id: X, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const riseExit = { type: "ZoneChanged", data: {
      object_id: RISE, from: "Stack", to: "Graveyard", record: { entered_incarnation: 2 },
    } } as const;
    const pass = { type: "PassPriority" } as const;
    const submitAction = vi.fn(async () => {
      await Promise.resolve();
      pile.getBoundingClientRect = () => new DOMRect(210, 120, 40, 56);
      return { events: [arrival, riseExit] };
    });
    const adapter = buildEngineAdapterMock(pre, {
      submitAction,
      getSnapshot: async () => ({
        state: post, legalResult: buildLegalActionsResult({ actions: [pass] }), seq: 1,
      }),
    });
    useGameStore.setState({
      adapter, gameState: pre, waitingFor: pre.waiting_for, legalActions: [pass], gameMode: "ai",
    });
    renderOverlay();
    let run!: Promise<void>;
    await act(async () => {
      run = dispatchAction(pass, finalPasser);
    });
    // The resolving spell's stack exit can animate before the arrival commits.
    for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
      await act(async () => { await vi.advanceTimersByTimeAsync(20); });
    }
    expect(useGameStore.getState().gameState).toBe(post);
    await run;
    expect(submitAction).toHaveBeenCalledExactlyOnceWith(pass, finalPasser);
    const tile = landingSurface();
    tile.dataset.permanentCard = String(X);
    container.append(tile);
    act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
    expect(castArcs().find((arc) => arc.mode === "resolve-permanent")?.board?.from).toMatchObject({ x: 30, y: 48 });
  });

  it("falls back to the ordinary arrival flight when an advanced delivery skips board motion", async () => {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    mountAnchor(container, "data-library-pile", 0, 10, 20);
    const { pre, post, adapter, selection, submitAction, expectSettled } = evolvingWildsArrival();
    useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
    renderOverlay();
    let run!: Promise<void>;
    await act(async () => {
      run = dispatchAction(selection, 0);
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    await run;
    expect(submitAction).toHaveBeenCalledExactlyOnceWith(selection, 0);
    expectSettled();
    expect(useGameStore.getState().gameState).toBe(post);
    expect(useGameStore.getState().gameState?.objects[X]).toMatchObject({
      name: "Forest", zone: "Battlefield", tapped: true, incarnation: 2,
    });
    const offer = layer.present.mock.calls.map(([spec]) => spec).find((spec) => spec.kind === "flight");
    expect(offer).toMatchObject({
      kind: "flight", objectId: X, route: { from: "Library", to: "Battlefield" },
    });
    expect(offer?.kind === "flight" && offer.board).toBeUndefined();
    expect(offer?.kind === "flight" && offer.pace > 0).toBe(true);
    expect(offer?.kind === "flight" && offer.startFace?.cardName).toBe("Forest");
    expect(castArcs()).toEqual([]);
  });

  it.each(["minimal", "reduced motion"] as const)(
    "gives an advanced delivery one authorized arrival cue at %s",
    async (mode) => {
      vi.useFakeTimers();
      layer.supported = true;
      if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
      else {
        motion.reduced = true;
        vi.stubGlobal("matchMedia", (query: string) => ({
          matches: query === "(prefers-reduced-motion: reduce)",
          addEventListener() {},
          removeEventListener() {},
        }));
      }
      const { container } = render(<div />);
      mountAnchor(container, "data-library-pile", 0, 10, 20);
      const tile = mountAnchor(container, "data-permanent-card", X, 200, 150);
      tile.dataset.objectId = String(X);
      const { pre, post, seq, adapter, selection, submitAction, expectSettled } = evolvingWildsArrival();
      useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
      renderOverlay();
      let run!: Promise<void>;
      await act(async () => {
        run = dispatchAction(selection, 0);
      });
      // Stop at the commit, inside the still arrival's 160 ms claim window.
      for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
        await act(async () => { await vi.advanceTimersByTimeAsync(20); });
      }
      expect(submitAction).toHaveBeenCalledExactlyOnceWith(selection, 0);
      expectSettled();
      expect(useGameStore.getState().gameState).toBe(post);
      expect(useGameStore.getState().gameState?.objects[X]).toMatchObject({
        name: "Forest", zone: "Battlefield", tapped: true, incarnation: 2,
      });
      expect(useGameStore.getState().presentedEvents).toBeNull();
      act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, seq, tile));
      await run;
      const flashes = tile.querySelectorAll("[data-arrival-flash]");
      expect(flashes).toHaveLength(1);
      expect(flashes[0]?.querySelector("img, [role='img']")).toBeNull();
      expect(flashes[0]?.textContent).toBe("");
      expect(vi.mocked(CardRevealBurst)).not.toHaveBeenCalled();
      expect(particles.summonBurst).not.toHaveBeenCalled();
      expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
      expect(castArcs()).toEqual([]);
      act(() => discardPresentationTail(seq));
    },
  );

  it.each(["minimal", "reduced motion"] as const)(
    "paints one visible still cue on an advanced reply's drawer fallback anchor at %s",
    async (mode) => {
      vi.useFakeTimers();
      layer.supported = true;
      if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
      else {
        motion.reduced = true;
        vi.stubGlobal("matchMedia", (query: string) => ({
          matches: query === "(prefers-reduced-motion: reduce)",
          addEventListener() {},
          removeEventListener() {},
        }));
      }
      const { container } = render(<div />);
      mountAnchor(container, "data-library-pile", 0, 10, 20);
      const drawer = document.createElement("div");
      drawer.setAttribute("role", "dialog");
      drawer.dataset.battlefieldDrawer = "right";
      container.append(drawer);
      const tile = mountAnchor(drawer, "data-permanent-card", X, 500, 100);
      tile.dataset.objectId = String(X);
      tile.dataset.objectIncarnation = "2";
      const { pre, post, seq, adapter, selection, submitAction, expectSettled } = evolvingWildsArrival();
      useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
      renderOverlay();
      let run!: Promise<void>;
      await act(async () => {
        run = dispatchAction(selection, 0);
      });
      // Stop at the commit, inside the still arrival's 160 ms claim window.
      for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
        await act(async () => { await vi.advanceTimersByTimeAsync(20); });
      }
      expect(submitAction).toHaveBeenCalledExactlyOnceWith(selection, 0);
      expectSettled();
      expect(useGameStore.getState().gameState).toBe(post);
      expect(useGameStore.getState().gameState?.objects[X]).toMatchObject({
        name: "Forest", zone: "Battlefield", tapped: true, incarnation: 2,
      });
      expect(useGameStore.getState().presentedEvents).toBeNull();
      act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, seq, tile));
      await run;
      const flashes = drawer.querySelectorAll("[data-arrival-flash]");
      expect(flashes).toHaveLength(1);
      expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
      expect(flashes[0]?.querySelector("img, [role='img']")).toBeNull();
      expect(flashes[0]?.textContent).toBe("");
      expect(vi.mocked(CardRevealBurst)).not.toHaveBeenCalled();
      expect(particles.summonBurst).not.toHaveBeenCalled();
      expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
      expect(castArcs()).toEqual([]);
      act(() => discardPresentationTail(seq));
    },
  );

  it.each([
    ["minimal", "still", false],
    ["minimal", "still", true],
    ["reduced motion", "still", false],
    ["reduced motion", "still", true],
    ["classic", "classic", false],
    ["classic", "classic", true],
  ] as const)(
    "presents an unclaimed arrival's real lands summary from its opponent rows scrollport only while visible (%s, %s, clipped: %s)",
    async (mode, branch, clipped) => {
      vi.useFakeTimers();
      layer.supported = true;
      const { collapseLands, cardAnimationStyle } = usePreferencesStore.getState();
      usePreferencesStore.setState({ collapseLands: "on" });
      if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
      else if (mode === "reduced motion") {
        motion.reduced = true;
        vi.stubGlobal("matchMedia", (query: string) => ({
          matches: query === "(prefers-reduced-motion: reduce)",
          addEventListener() {},
          removeEventListener() {},
        }));
      } else {
        usePreferencesStore.setState({ cardAnimationStyle: "classic" });
      }
      const { pre, post, seq, adapter, selection, submitAction, expectSettled } =
        evolvingWildsArrival(branch === "classic" ? "direct" : "advanced");
      try {
        const { container } = render(<div />);
        mountAnchor(container, "data-library-pile", 0, 10, 20);
        useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
        renderOverlay();
        let run!: Promise<void>;
        await act(async () => {
          run = dispatchAction(selection, 0);
        });
        // Stop at the commit, inside the still arrival's 160 ms claim window.
        for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
          await act(async () => { await vi.advanceTimersByTimeAsync(20); });
        }
        expect(submitAction).toHaveBeenCalledExactlyOnceWith(selection, 0);
        expectSettled();
        expect(useGameStore.getState().gameState).toBe(post);
        expect(useGameStore.getState().gameState?.objects[X]).toMatchObject({
          name: "Forest", zone: "Battlefield", tapped: true, incarnation: 2,
        });
        if (branch === "still") expect(useGameStore.getState().presentedEvents).toBeNull();
        const lands = post.battlefield.map((id) => post.objects[id]);
        expect(lands.map((land) => land.id)).toEqual([X]);
        const { summary } = mountOpponentLandsSummary(
          lands,
          new DOMRect(300, 80, 400, 200),
          clipped ? new DOMRect(360, 300, 80, 30) : new DOMRect(360, 120, 80, 30),
        );
        expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
        // No claim arrives inside the 160 ms window: the timeout must resolve the real summary.
        await act(async () => { await vi.advanceTimersByTimeAsync(161); });
        await run;
        const flashes = summary.querySelectorAll("[data-arrival-flash]");
        if (clipped) {
          expect(flashes).toHaveLength(0);
          expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
          expect(particles.summonBurst).not.toHaveBeenCalled();
          expect(vi.mocked(CardRevealBurst)).not.toHaveBeenCalled();
        } else if (branch === "still") {
          expect(flashes).toHaveLength(1);
          expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
          expect(flashes[0]?.querySelector("img, [role='img']")).toBeNull();
          expect(flashes[0]?.textContent).toBe("");
          expect(particles.summonBurst).not.toHaveBeenCalled();
          expect(vi.mocked(CardRevealBurst)).not.toHaveBeenCalled();
        } else {
          expect(flashes).toHaveLength(0);
          expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
          expect(particles.summonBurst).toHaveBeenCalledTimes(1);
          expect(particles.summonBurst.mock.calls[0]?.slice(0, 2)).toEqual([400, 135]);
          // Classic's own reveal opens at the same visible center.
          const reveals = vi.mocked(CardRevealBurst).mock.calls.map(([props]) => props.position);
          expect(reveals.length).toBeGreaterThan(0);
          for (const position of reveals) expect(position).toEqual({ x: 400, y: 135 });
        }
        expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
        expect(castArcs()).toEqual([]);
      } finally {
        act(() => {
          discardPresentationTail(seq);
          usePreferencesStore.setState({ collapseLands, cardAnimationStyle });
        });
      }
    },
  );

  it.each(["minimal", "reduced motion"] as const)(
    "paints one visible still cue when an unclaimed advanced arrival ages out at %s",
    async (mode) => {
      vi.useFakeTimers();
      layer.supported = true;
      if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
      else {
        motion.reduced = true;
        vi.stubGlobal("matchMedia", (query: string) => ({
          matches: query === "(prefers-reduced-motion: reduce)",
          addEventListener() {},
          removeEventListener() {},
        }));
      }
      const { container } = render(<div />);
      mountAnchor(container, "data-library-pile", 0, 10, 20);
      const tile = mountAnchor(container, "data-permanent-card", X, 200, 150);
      tile.dataset.objectId = String(X);
      tile.dataset.objectIncarnation = "2";
      const { pre, post, seq, adapter, selection, submitAction, expectSettled } = evolvingWildsArrival();
      useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
      renderOverlay();
      let run!: Promise<void>;
      await act(async () => {
        run = dispatchAction(selection, 0);
      });
      for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
        await act(async () => { await vi.advanceTimersByTimeAsync(20); });
      }
      expect(useGameStore.getState().gameState).toBe(post);
      expect(useGameStore.getState().presentedEvents).toBeNull();
      // No claim arrives inside the 160 ms window: the timeout must show the same still cue.
      await act(async () => { await vi.advanceTimersByTimeAsync(161); });
      await run;
      expect(submitAction).toHaveBeenCalledExactlyOnceWith(selection, 0);
      expectSettled();
      const flashes = tile.querySelectorAll("[data-arrival-flash]");
      expect(flashes).toHaveLength(1);
      expect(flashes[0]?.querySelector("img, [role='img']")).toBeNull();
      expect(flashes[0]?.textContent).toBe("");
      expect(vi.mocked(CardRevealBurst)).not.toHaveBeenCalled();
      expect(particles.summonBurst).not.toHaveBeenCalled();
      expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
      expect(castArcs()).toEqual([]);
      act(() => discardPresentationTail(seq));
    },
  );

  it.each(["withheld", "no-op"] as const)("requires the presented receipt for a %s still pile arrival", (delivery) => {
    vi.useFakeTimers();
    layer.supported = true;
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const hidden = { ...elves.params({ zone: "Library", incarnation: 1 }).build(), display_visible_to_viewer: false };
    const pre = buildGameState({ objects: buildObjectMap(hidden) });
    const post = stateWith(elves.onBattlefield().params({ incarnation: 2 }).build());
    const arrival = { type: "ZoneChanged", data: {
      object_id: X, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const run = (presentedEvents: readonly GameEvent[]) => {
      cleanup();
      vi.clearAllTimers();
      useAnimationStore.getState().clearQueue();
      useGameStore.getState().reset();
      currentSnapshot.clear();
      vi.clearAllMocks();
      const { container } = render(<div />);
      const source = mountAnchor(container, "data-library-pile", 0, 10, 20);
      useGameStore.setState({ gameState: pre });
      currentSnapshot.set(X, source.getBoundingClientRect());
      useAnimationStore.getState().setAnimationNewState(post);
      useAnimationStore.getState().enqueueSteps(normalizeEvents([arrival], {
        preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
        pileArrivalPolicy: { kind: "commit-owned", delivery },
      }), 1);
      renderOverlay();
      act(() => useGameStore.getState().commitEngineSnapshot(
        { state: post, seq: 1, legalResult: buildLegalActionsResult() },
        { events: [arrival], presentedEvents: [...presentedEvents] },
      ));
      const tile = mountAnchor(container, "data-permanent-card", X, 200, 150);
      tile.dataset.objectId = String(X);
      tile.dataset.objectIncarnation = "2";
      const presented = useGameStore.getState().presentedEvents;
      act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
      act(() => { vi.advanceTimersByTime(200); });
      return { tile, presented };
    };

    const refused = run([]);
    expect(refused.presented).toBeNull();
    expect(refused.tile.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
    expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
    expect(castArcs()).toEqual([]);
    act(() => discardPresentationTail(1));

    const accepted = run([arrival]);
    expect(accepted.presented?.has(arrival)).toBe(true);
    const flashes = accepted.tile.querySelectorAll("[data-arrival-flash]");
    expect(flashes).toHaveLength(1);
    expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
    expect(flashes[0]?.querySelector("img, [role='img']")).toBeNull();
    expect(flashes[0]?.textContent).toBe("");
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
    expect(castArcs()).toEqual([]);
    act(() => discardPresentationTail(1));
  });

  it("requires the presented receipt for an advanced hand arrival", async () => {
    vi.useFakeTimers();
    layer.supported = true;
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const piperId = 99;
    const abilityId = 100;
    const description = "{G}, {T}: You may put a creature card from your hand onto the battlefield.";
    // Seat 0 already paid {G} from Forest and tapped Piper. Both seats passed
    // over the ability; accepting the may puts the only eligible card in directly.
    const paidForest = arrivalForest.withId(98).onBattlefield().tapped().params({ incarnation: 1 }).build();
    const piper = gameObjectFactory.withId(piperId).named("Elvish Piper").creature(1, 1).ownedBy(ARRIVAL_HOST)
      .withCost(["Green"], 3).colored("Green").onBattlefield().tapped().params({
        card_types: { subtypes: ["Elf", "Shaman"] },
        incarnation: 1, display_visible_to_viewer: true,
        printed_ref: { oracle_id: "872ef617-7cdb-4a7a-85f5-efc9e12bece5", face_name: "Elvish Piper" },
      }).build();
    const bears = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2).ownedBy(ARRIVAL_HOST)
      .withCost(["Green"], 1).colored("Green").params({
        card_types: { subtypes: ["Bear"] },
        display_visible_to_viewer: true,
        printed_ref: { oracle_id: "14c8f55d-d177-4c25-a931-ebeb9e6062a0", face_name: "Grizzly Bears" },
      });
    const beforeChoice = arrivalTurn
      .withPlayers({ id: ARRIVAL_HOST, hand: [X] }, ARRIVAL_AI)
      .withObjects(paidForest, piper, bears.inHand().params({ incarnation: 1 }).build())
      .params({
        priority_player: ARRIVAL_HOST,
        next_object_id: abilityId + 1,
        resolving_stack_entry: buildStackEntry({
          id: abilityId, source_id: piperId, controller: ARRIVAL_HOST,
          kind: { type: "ActivatedAbility", data: {
            source_id: piperId, ability: { targets: [], announced_source_incarnation: 1, description },
          } },
        }),
      })
      .optionalEffectChoice({ player: ARRIVAL_HOST, source_id: piperId, source_display_name: piper.name, description })
      .build();
    const arrived = bears.onBattlefield().params({ incarnation: 2, entered_battlefield_turn: ARRIVAL_TURN }).build();
    const arrival = { type: "ZoneChanged", data: {
      object_id: X, from: "Hand", to: "Battlefield", record: { entered_incarnation: 2 },
    } } satisfies GameEvent;
    const accept = { type: "DecideOptionalEffect", data: { accept: true } } satisfies GameAction;
    for (const receipt of ["missing", "matching"] as const) {
      const { container } = render(<div />);
      const { pre, post, seq, adapter, submitAction, expectSettled } = arrivalTranscript(beforeChoice, accept, {
        objects: buildObjectMap(paidForest, piper, arrived),
        battlefield: [paidForest.id, piperId, X],
        players: beforeChoice.players.map((player) => player.id === ARRIVAL_HOST ? { ...player, hand: [] } : player),
      }, [arrival, { type: "EffectResolved", data: { kind: "ChangeZone", source_id: piperId } }]);
      const tile = mountAnchor(container, "data-permanent-card", X, 200, 150);
      tile.dataset.objectId = String(X);
      tile.dataset.objectIncarnation = "2";
      useGameStore.setState({ adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai" });
      renderOverlay();
      let run!: Promise<void>;
      await act(async () => {
        run = dispatchAction(accept, ARRIVAL_HOST);
      });
      for (let elapsed = 0; elapsed < 1000 && useGameStore.getState().gameState !== post; elapsed += 20) {
        await act(async () => { await vi.advanceTimersByTimeAsync(20); });
      }
      expect(submitAction).toHaveBeenCalledExactlyOnceWith(accept, ARRIVAL_HOST);
      expectSettled();
      expect(useGameStore.getState().gameState).toBe(post);
      expect(useGameStore.getState().eventHistory).toContain(arrival);
      expect(useGameStore.getState().gameState?.objects[X]).toMatchObject({
        name: "Grizzly Bears", zone: "Battlefield", tapped: false, incarnation: 2,
      });
      expect(useGameStore.getState().gameState?.objects[piperId]).toMatchObject({ zone: "Battlefield", tapped: true });
      expect(useGameStore.getState().presentedEvents).toBeNull();
      // Keep the advanced dispatch and its landing registration identical up to the claim.
      if (receipt === "matching") act(() => useGameStore.setState({ presentedEvents: new Set([arrival]) }));
      expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
      act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, seq, tile));
      await run;
      const rings = receipt === "matching" ? 1 : 0;
      expect(tile.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
      expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
      expect(layer.present.mock.calls.filter(([spec]) => spec.kind === "flight")).toEqual([]);
      expect(castArcs()).toEqual([]);
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
      act(() => discardPresentationTail(seq));
      cleanup();
      vi.clearAllTimers();
      useAnimationStore.getState().clearQueue();
      useGameStore.getState().reset();
      currentSnapshot.clear();
      vi.clearAllMocks();
    }
  });

  it.each(["interaction", "action"] as const)("commits a prompt-driven stack exit without queuing a flight (%s)", async (path) => {
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Graveyard" } } as const;
    const pre = {
      ...stateWith(elves.params({ zone: "Stack" }).build()),
      waiting_for: { type: "LibraryTopArrangement", data: { chooser: 0, sets: [] } },
      resolving_stack_entry: buildStackEntry({ id: X, source_id: X }),
    } satisfies GameState;
    const post = stateWith(elves.inGraveyard().build());
    const adapter = buildEngineAdapterMock(pre, {
      submitInteraction: async () => ({ events: [exit] }),
      submitAction: async () => ({ events: [exit] }),
      getSnapshot: async () => ({ state: post, legalResult: buildLegalActionsResult(), seq: 1 }),
    });
    useGameStore.setState({ adapter, gameState: pre, gameMode: "ai" });
    layer.supported = true;
    renderOverlay();
    await act(async () => {
      if (path === "interaction") {
        await dispatchInteraction({
          interactionId: "arrange" as InteractionId,
          response: { type: "libraryTopArrangement", data: { arrangements: [] } },
        }, 0);
      } else {
        await dispatchAction({ type: "ArrangeLibraryTop", data: { arrangements: [] } }, 0);
      }
    });
    expect(useGameStore.getState().gameState).toBe(post);
    expect(useGameStore.getState().eventHistory).toContain(exit);
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(layer.present).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
  });

  it.each([
    ["Graveyard", "data-graveyard-pile"], ["Exile", "data-exile-pile"],
    ["Hand", "data-opponent-hand-card"], ["Library", "data-library-pile"], ["Command", "data-command-card"],
  ] as const)("flies a stack exit to its owner's %s anchor", (zone, attr) => {
    layer.supported = true;
    const card = gameObjectFactory.withId(X).ownedBy(1).controlledBy(0);
    const spell = zone === "Command" ? card.commander().named("Isamaru, Hound of Konda") : card.named("Opt").instant();
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: zone } } as const;
    const { container } = render(<div />);
    mountAnchor(container, attr, zone === "Hand" || zone === "Command" ? X : 1, 250, 200);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(exit, spell.params({ zone: "Stack" }).build(), spell.params({ zone }).build());
    renderOverlay();
    commitPresentedState([exit]);
    const offer = layer.present.mock.calls[0]?.[0];
    expect(offer).toMatchObject({ route: { from: "Stack", to: zone, ownerId: 1 } });
    expect(offer?.kind === "flight" && offer.board?.aim()).toMatchObject({ x: 270, y: 228 });
    expect(castArcs()).toEqual([]);
  });

  it.each([
    ["classic", true], ["classic", false], ["webgl", true], ["webgl", false],
  ] as const)("launches a committed graveyard arrival without waiting for art (%s, ready: %s)", (style, ready) => {
    layer.supported = true;
    usePreferencesStore.setState({ cardAnimationStyle: style });
    const oracle = "68954295-54e3-4303-a6bc-fc4547a4e3a3";
    const normal = "https://cards.scryfall.io/normal/front/a/b/ab.jpg";
    const art = "https://cards.scryfall.io/art_crop/front/a/b/ab.jpg";
    const warm = vi.spyOn(printings, "warmCardPrintingMetadata").mockReturnValue(undefined);
    const resident = vi.spyOn(printings, "residentNormalPrinting").mockReturnValue({
      id: "ab", set: "m15", set_name: "Magic 2015", collector_number: "1", released_at: "2014-07-18",
      frame: "2015", full_art: false, frame_effects: [], border_color: "black", faces: [{ normal, art_crop: art }],
    });
    const arrival = { type: "ZoneChanged", data: {
      object_id: X, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const printed = elves.params({ printed_ref: { oracle_id: oracle, face_name: "Llanowar Elves" } });
    const { container } = render(<div />);
    const pile = mountAnchor(container, "data-graveyard-pile", 0, 10, 20);
    pile.dataset.groupedIds = String(X);
    seed(arrival, printed.inGraveyard().params({ incarnation: 1 }).build(), printed.onBattlefield().params({ incarnation: 2 }).build(),
      (preEventState, postEventState) => normalizeEvents([arrival], { preEventState, postEventState, positions: capturePositionSnapshot() }));
    renderOverlay();
    expect(castArcs()).toEqual([]);
    expect(layer.present).not.toHaveBeenCalled();

    const tile = landingSurface();
    tile.dataset.permanentCard = String(X);
    tile.dataset.objectIncarnation = "2";
    const crop = document.createElement("img");
    crop.dataset.permanentArt = "";
    crop.src = art;
    crop.getBoundingClientRect = () => new DOMRect(335, 199, 53, 43);
    const front = document.createElement("img");
    front.src = normal;
    for (const img of [front, crop]) {
      Object.defineProperties(img, { complete: { value: img !== front || ready }, naturalWidth: { value: 110 }, naturalHeight: { value: 62 } });
    }
    tile.append(crop);
    container.append(tile);
    try {
      commitPresentedState([arrival]);
      act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
      const spec = layer.present.mock.calls[0]?.[0];
      const board = style === "classic" ? castArcs()[0]?.board : spec?.kind === "flight" ? spec.board : undefined;
      expect(board?.from).toMatchObject({ x: 30, y: 48 });
      expect(board?.aim()).toMatchObject({ x: 361.5, y: 224 });
      const aim = board?.artAim?.(front);
      if (ready) expect(aim).toMatchObject({
        pose: { x: 361.5, y: 220.5, w: 53, h: 43 },
        imageAspect: 110 / 62,
      });
      else expect(aim).toBeNull();
      expect(warm).not.toHaveBeenCalled();
    } finally {
      warm.mockRestore();
      resident.mockRestore();
    }
  });

  describe.each(["classic", "webgl"] as const)("pile arrivals at a joined or folded pile (%s)", (style) => {
    it.each([
      { label: "a tapped Forest visible", covered: false, clipped: false, mode: "motion" },
      { label: "a tapped Forest clipped", covered: false, clipped: true, mode: "motion" },
      ...["motion", "minimal", "reduced motion"].flatMap((mode) => [
        { label: "a fifth tapped Forest covered by its visible pile", covered: true, clipped: false, mode },
        { label: "a fifth tapped Forest covered by its clipped pile", covered: true, clipped: true, mode },
      ]),
    ])("$label inside an open battlefield drawer ($mode)", ({ covered, clipped, mode }) => {
      vi.useFakeTimers();
      layer.supported = true;
      if (mode === "minimal") usePreferencesStore.setState({ vfxQuality: "minimal" });
      if (mode === "reduced motion") {
        motion.reduced = true;
        vi.stubGlobal("matchMedia", (query: string) => ({
          matches: query === "(prefers-reduced-motion: reduce)",
          addEventListener() {},
          removeEventListener() {},
        }));
      }
      const { collapseLands } = usePreferencesStore.getState();
      usePreferencesStore.setState({ cardAnimationStyle: style, collapseLands: "on" });
      // Evolving Wilds fetches a tapped Forest. Only matching tapped lands cover it.
      const forest = arrivalForest.ownedBy(1);
      const existing = [7, 8, 9, 10].map((id) =>
        forest.withId(id).onBattlefield().params({ incarnation: 1, tapped: covered }).build());
      const entrant = forest.withId(11);
      const before = entrant.inLibrary().params({ incarnation: 1, display_visible_to_viewer: false }).build();
      const after = entrant.onBattlefield().tapped().params({ incarnation: 2 }).build();
      const pre = gameStateFactory.withPlayers(0, { id: 1, library: [before.id] }).withObjects(...existing, before).build();
      const post = gameStateFactory.withPlayers(0, 1).withObjects(...existing, after).build();
      const event = { type: "ZoneChanged", data: {
        object_id: after.id, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
      } } as const;
      function OpponentLands() {
        const state = useGameStore((s) => s.gameState)!;
        const groups = groupByName(state.battlefield.map((id) => state.objects[id]), undefined, undefined, undefined, false);
        return <BattlefieldZoneOverflow groups={groups} zone="lands" side="right" opponentCards />;
      }

      const getRect = HTMLElement.prototype.getBoundingClientRect;
      const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
        if (this.matches("[data-zone-summary] > button")) return new DOMRect(300, 200, 40, 56);
        if (this.matches("[data-card-swing-clip]")) return new DOMRect(480, 80, 160, 120);
        if (this.matches("[data-permanent-card]")) {
          const own = this.dataset.permanentCard === String(after.id);
          return new DOMRect(own ? 560 : 500, clipped && (own || covered) ? 300 : 100, 40, 56);
        }
        return getRect.call(this);
      });
      const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
        return this.getBoundingClientRect().width;
      });
      try {
        useGameStore.setState({ gameState: pre });
        const { container } = render(<OpponentLands />);
        const source = mountAnchor(container, "data-library-pile", 1, 10, 20);
        const launcher = screen.getByRole("button", { name: /open lands drawer/i });
        fireEvent.click(launcher);
        const drawer = screen.getByRole("dialog");
        currentSnapshot.set(after.id, source.getBoundingClientRect());
        useAnimationStore.getState().setAnimationNewState(post);
        useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
          preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
        }), 1);
        renderOverlay();
        commitPresentedState([event]);

        const ownTile = drawer.querySelector(`[data-permanent-card="${after.id}"]`);
        const tile = covered ? drawer.querySelector(`[data-permanent-card][data-grouped-ids~="${after.id}"]`) : ownTile;
        if (covered) expect(ownTile).toBeNull();
        expect(tile).toHaveAttribute("data-object-incarnation", covered ? "1" : "2");
        if (clipped) {
          expect(launcher).toBeVisible();
          expect(arrivalSummarySurface(after.id)).toBe(launcher);
          const clip = tile!.closest("[data-card-swing-clip]")!;
          expect(tile!.getBoundingClientRect().top).toBeGreaterThan(clip.getBoundingClientRect().bottom);
        }
        const classicBurst = mode === "motion" && style === "classic";
        const expectCue = (due: boolean) => {
          const rings = due && !classicBurst && !clipped ? 1 : 0;
          expect(tile!.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
          expect(launcher.querySelector("[data-arrival-flash]")).toBeNull();
          expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
          expect(particles.summonBurst.mock.calls.map(([x, y]) => [x, y]))
            .toEqual(due && classicBurst ? [[320, 228]] : []);
          expect(castArcs()).toEqual([]);
          expect(layer.present).not.toHaveBeenCalled();
        };
        expectCue(!covered);
        act(() => { vi.advanceTimersByTime(159); });
        expectCue(!covered);
        act(() => { vi.advanceTimersByTime(1); });
        expectCue(true);
      } finally {
        cleanup();
        discardPresentationTail(1);
        usePreferencesStore.setState({ collapseLands });
        width.mockRestore();
        rect.mockRestore();
      }
    });

    it.each(([
      ["a fifth Forest from the library", "Library", "covered"],
      ["five returning Persistent Petitioners", "Graveyard", "representative"],
      ["a creature arriving as the only face in a folded row", "Graveyard", "folded"],
      ["a fifth Forest in a collapsed row", "Library", "summary"],
      ["a fifth Forest with no surface before timeout", "Library", "late"],
    ] as const).map(([label, from, kind]) => ({
      label, from, kind,
      // New flies a commit-owned board flight onto a joined pile's representative or a lone folded face; Classic keeps its burst.
      expectsFlight: style === "webgl" && (kind === "covered" || kind === "representative" || kind === "folded"),
    })))("$label", ({ from, kind, expectsFlight }) => {
      vi.useFakeTimers();
      layer.supported = true;
      usePreferencesStore.setState({ cardAnimationStyle: style });
      const { container } = render(<div />);
      const source = mountAnchor(container, `data-${from.toLowerCase()}-pile`, 0, 10, 20);
      const ids = [7, 8, 9, 10, 11];
      const forest = from === "Library";
      const arriving = kind === "folded" ? ids.slice(0, 1) : forest ? ids.slice(4) : ids;
      const card = forest ? gameObjectFactory.named("Forest").land() : gameObjectFactory.named("Persistent Petitioners").creature(1, 3);
      const other = gameObjectFactory.named("Grizzly Bears").creature(2, 2);
      const before = ids.map(id => (kind === "folded" && id !== ids[0] ? other : card).withId(id).params({
        zone: arriving.includes(id) ? from : "Battlefield", incarnation: 1, display_visible_to_viewer: true,
      }).build());
      const after = before.map((obj): GameObject => arriving.includes(obj.id)
        ? { ...obj, zone: "Battlefield", incarnation: 2 } : obj);
      const pre = buildGameState({ objects: buildObjectMap(...before), battlefield: ids.filter(id => !arriving.includes(id)) });
      const post = buildGameState({ objects: buildObjectMap(...after), battlefield: ids });
      const events = arriving.map((object_id): GameEvent => ({ type: "ZoneChanged", data: {
        object_id, from, to: "Battlefield", record: { entered_incarnation: 2 },
      } }));
      useGameStore.setState({ gameState: pre });
      for (const id of arriving) currentSnapshot.set(id, source.getBoundingClientRect());
      useAnimationStore.getState().setAnimationNewState(post);
      useAnimationStore.getState().enqueueSteps(normalizeEvents(events, {
        preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
      }), 1);
      renderOverlay();
      commitPresentedState(events);
      if (kind === "late") act(() => { vi.advanceTimersByTime(161); });
      const pile = kind === "summary"
        ? document.createElement("button") : mountAnchor(container, "data-permanent-card", ids[0], 300, 200);
      if (kind === "summary") {
        container.dataset.zoneSummary = "lands";
        Object.defineProperty(pile, "offsetWidth", { value: 40 });
        pile.getBoundingClientRect = () => new DOMRect(300, 200, 40, 56);
        container.append(pile);
      }
      const representative = after.find((obj) => obj.id === ids[0])!;
      pile.dataset.objectId = String(representative.id);
      pile.dataset.objectIncarnation = String(representative.incarnation ?? 0);
      if (kind !== "folded") {
        pile.dataset.groupedIds = ids.join(" ");
        pile.dataset.groupedOccurrences = after.map((obj) => `${obj.id}:${obj.incarnation ?? 0}`).join(" ");
      }
      const claim = (tile: HTMLElement) => takeCardLanding(arriving[0], 2, useGameStore.getState().gameSessionGeneration, 1, tile);
      if (kind === "representative") act(() => claim(pile));
      if (kind === "folded") {
        const row = document.createElement("div");
        row.dataset.battlefieldRow = "creatures";
        row.dataset.pileLayout = "beside";
        const badge = document.createElement("button");
        badge.dataset.permanentCount = "row-total";
        row.append(pile, badge);
        container.append(row);
        act(() => claim(pile));
        if (!expectsFlight) expect(particles.summonBurst).toHaveBeenCalledTimes(1);
      }
      act(() => { vi.advanceTimersByTime(161); });
      act(() => claim(pile));
      if (expectsFlight) {
        const offers = layer.present.mock.calls
          .map(([spec]) => spec)
          .filter((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> => spec.kind === "flight");
        expect(offers.map((offer) => offer.objectId).sort((a, b) => a - b))
          .toEqual([...arriving].sort((a, b) => a - b));
        for (const offer of offers) {
          expect(offer).toMatchObject({
            kind: "flight", route: { from, to: "Battlefield" },
          });
          expect(offer.pace > 0).toBe(true);
          expect(offer.board).toBeDefined();
          // A real renderer exits on hold; every flight must resolve its grouped
          // representative or lone folded face before it can land.
          expect(offer.board?.aim()).toMatchObject({ x: 320, y: 228, w: 40, h: 56 });
        }
        for (const offer of offers) act(() => { offer.board?.complete(); });
        for (const id of arriving) {
          expect(flightVeilCovers(useAnimationStore.getState(), id, "Battlefield")).toBe(false);
        }
        expect(particles.summonBurst).not.toHaveBeenCalled();
        expect(castArcs()).toEqual([]);
      } else {
        expect(particles.summonBurst.mock.calls.map(([x, y]) => [x, y])).toEqual(kind === "late" ? [] : arriving.map(() => [320, 228]));
        expect(castArcs()).toEqual([]);
        expect(layer.present).not.toHaveBeenCalled();
      }
    });
  });

  function launchLoneFoldedArrival(printedRef?: { oracle_id: string; face_name: string }) {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    const source = mountAnchor(container, "data-graveyard-pile", 0, 10, 20);
    const ids = [7, 8, 9, 10, 11];
    const arriving = ids[0];
    const petitioners = gameObjectFactory.named("Persistent Petitioners").creature(1, 3);
    const card = printedRef ? petitioners.params({ printed_ref: printedRef }) : petitioners;
    const other = gameObjectFactory.named("Grizzly Bears").creature(2, 2);
    const before = ids.map((id) => (id === arriving ? card : other).withId(id).params({
      zone: id === arriving ? "Graveyard" : "Battlefield", incarnation: 1, display_visible_to_viewer: true,
    }).build());
    const after = before.map((obj): GameObject => obj.id === arriving
      ? { ...obj, zone: "Battlefield", incarnation: 2 } : obj);
    const pre = buildGameState({ objects: buildObjectMap(...before), battlefield: ids.filter((id) => id !== arriving) });
    const post = buildGameState({ objects: buildObjectMap(...after), battlefield: ids });
    const event = { type: "ZoneChanged", data: {
      object_id: arriving, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    useGameStore.setState({ gameState: pre });
    currentSnapshot.set(arriving, source.getBoundingClientRect());
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    commitPresentedState([event]);
    const tile = mountAnchor(container, "data-permanent-card", arriving, 300, 200);
    tile.dataset.objectId = String(arriving);
    tile.dataset.objectIncarnation = "2";
    const row = document.createElement("div");
    row.dataset.battlefieldRow = "creatures";
    row.dataset.pileLayout = "beside";
    const badge = document.createElement("button");
    badge.dataset.permanentCount = "row-total";
    row.append(tile, badge);
    container.append(row);
    act(() => takeCardLanding(arriving, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
    act(() => { vi.advanceTimersByTime(161); });
    const offer = layer.present.mock.calls
      .map(([spec]) => spec)
      .find((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> => spec.kind === "flight" && spec.objectId === arriving);
    return { container, row, tile, badge, offer };
  }

  it("moves a lone folded arrival's cue to the launcher when its row becomes button-only", () => {
    const { row, tile, badge, offer } = launchLoneFoldedArrival();
    expect(offer?.board?.aim()).toMatchObject({ x: 320, y: 228, w: 40, h: 56 });
    const launcher = document.createElement("button");
    launcher.type = "button";
    launcher.setAttribute("data-creature-pile-launcher", "");
    launcher.dataset.groupedIds = String(X);
    launcher.getBoundingClientRect = () => new DOMRect(360, 260, 80, 30);
    Object.defineProperty(launcher, "offsetWidth", { value: 80 });
    Object.defineProperty(launcher, "offsetHeight", { value: 30 });

    releaseFlightThroughCardFlight(offer, () => {
      // The button-only row unmounts the folded face and leaves the launcher.
      tile.remove();
      tile.getBoundingClientRect = () => new DOMRect();
      badge.remove();
      row.dataset.pileLayout = "button";
      row.append(launcher);
    });
    expect(launcher.querySelectorAll(":scope > [data-arrival-flash]")).toHaveLength(1);
    expect(tile.querySelector("[data-arrival-flash]")).toBeNull();
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(CardRevealBurst).not.toHaveBeenCalled();
    act(() => discardPresentationTail(1));
  });

  it.each([
    ["the resident normal URL matches", true],
    ["the resident normal URL differs", false],
  ] as const)("checks a lone folded face's own art when %s", (_case, matchesPrinting) => {
    // Persistent Petitioners from crates/engine/tests/fixtures/integration_cards/p.jsonl.
    const oracle = "0e488c6c-aae2-450f-b969-7bb5a1b37a66";
    const printingId = "115e864c-a47f-48f6-a0e1-739e1427cb37";
    const normal = `https://cards.scryfall.io/normal/front/1/1/${printingId}.jpg`;
    const art = `https://cards.scryfall.io/art_crop/front/1/1/${printingId}.jpg`;
    const printing = {
      id: printingId, set: "rna", set_name: "Ravnica Allegiance", collector_number: "44",
      released_at: "2019-01-25", frame: "2015", full_art: false, frame_effects: [], border_color: "black",
      faces: [{ normal, art_crop: art }],
    };
    const warm = vi.spyOn(printings, "warmCardPrintingMetadata").mockReturnValue(undefined);
    const resident = vi.spyOn(printings, "residentNormalPrinting")
      .mockImplementation((requestedOracle, requestedNormal) =>
        requestedOracle === oracle && requestedNormal === normal ? printing : undefined);
    let board: NonNullable<Extract<CardVfxSpec, { kind: "flight" }>["board"]> | undefined;
    try {
      const { container, tile, offer } = launchLoneFoldedArrival({
        oracle_id: oracle, face_name: "Persistent Petitioners",
      });
      board = offer?.board;
      if (!board) throw new Error("expected an offered board flight");
      const flightBoard = board;
      expect(flightBoard.artAim).toBeTypeOf("function");
      const crop = document.createElement("img");
      crop.dataset.permanentArt = "";
      crop.src = art;
      crop.getBoundingClientRect = () => new DOMRect(304, 204, 32, 24);
      const front = document.createElement("img");
      front.src = matchesPrinting ? normal : "https://cards.scryfall.io/normal/front/a/b/ab.jpg";
      for (const img of [front, crop]) {
        Object.defineProperties(img, { complete: { value: true }, naturalWidth: { value: 110 }, naturalHeight: { value: 62 } });
      }
      tile.append(crop);
      expect(flightBoard.aim()).toMatchObject({ x: 320, y: 228, w: 40, h: 56 });
      const aim = flightBoard.artAim?.(front);
      expect(resident).toHaveBeenCalledWith(oracle, front.src);
      expect(warm).not.toHaveBeenCalled();
      if (!matchesPrinting) {
        expect(aim).toBeNull();
        return;
      }
      expect(aim).toMatchObject({
        pose: { x: 320, y: 216, w: 32, h: 24 },
        imageAspect: 110 / 62,
      });

      // A new row tile takes over the aim while the previous art is still attached.
      tile.dataset.permanentCard = tile.dataset.objectId = String(X + 1);
      tile.dataset.objectIncarnation = "1";
      const current = mountAnchor(container, "data-permanent-card", X, 420, 260);
      current.dataset.objectId = String(X);
      current.dataset.objectIncarnation = "2";
      expect(flightBoard.aim()).toMatchObject({ x: 440, y: 288, w: 40, h: 56 });
      expect(flightBoard.artAim?.(front)).toBeNull();
    } finally {
      act(() => { board?.complete(); });
      act(() => discardPresentationTail(1));
      warm.mockRestore();
      resident.mockRestore();
    }
  });

  it.each([
    ["only priority changes", "priority"],
    ["the Forest is replaced by another incarnation", "replaced"],
    ["the Forest leaves the battlefield", "left"],
    ["the Forest changes controller", "controller"],
    ["the Forest's face is withdrawn", "hidden"],
    ["the board changes perspective", "perspective"],
    ["the arrival commit is superseded before publication", "superseded"],
    ["the original commit does not present the arrival", "unpresented"],
  ] as const)("admits a fifth Forest's timed New flight across a second commit only if authorized (%s)", (_label, fate) => {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    const source = mountAnchor(container, "data-library-pile", 0, 10, 20);
    const ids = [7, 8, 9, 10, 11];
    const forest = gameObjectFactory.named("Forest").land();
    const before = ids.map((id) => forest.withId(id).params({
      zone: id === 11 ? "Library" : "Battlefield", incarnation: 1, display_visible_to_viewer: true,
    }).build());
    const after = before.map((obj): GameObject => obj.id === 11
      ? { ...obj, zone: "Battlefield", incarnation: 2 } : obj);
    const pre = buildGameState({ objects: buildObjectMap(...before), battlefield: ids.filter((id) => id !== 11) });
    const post = buildGameState({ objects: buildObjectMap(...after), battlefield: ids });
    const event = { type: "ZoneChanged", data: {
      object_id: 11, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    useGameStore.setState({ gameState: pre });
    currentSnapshot.set(11, source.getBoundingClientRect());
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    if (fate !== "superseded") commitPresentedState(fate === "unpresented" ? [] : [event]);
    const pile = mountAnchor(container, "data-permanent-card", ids[0], 300, 200);
    pile.dataset.objectId = String(ids[0]);
    pile.dataset.objectIncarnation = "1";
    pile.dataset.groupedIds = ids.join(" ");
    pile.dataset.groupedOccurrences = after.map((obj) => `${obj.id}:${obj.incarnation}`).join(" ");
    act(() => { vi.advanceTimersByTime(80); });
    expect(layer.present).not.toHaveBeenCalled();
    const nextObjects = after.map((obj): GameObject => {
      if (obj.id !== 11) return { ...obj };
      if (fate === "replaced") return { ...obj, incarnation: 3 };
      if (fate === "left") return { ...obj, zone: "Graveyard" };
      if (fate === "controller") return { ...obj, controller: 1 };
      if (fate === "hidden") return { ...obj, display_visible_to_viewer: false };
      return { ...obj };
    });
    const nextState: GameState = {
      ...post, objects: buildObjectMap(...nextObjects), priority_player: 1,
      waiting_for: { type: "Priority", data: { player: 1 } },
      battlefield: fate === "left" ? ids.filter((id) => id !== 11) : ids,
      ...(fate === "perspective" && { active_player: 1, turn_decision_controller: 0 }),
    };
    act(() => useGameStore.getState().commitEngineSnapshot(
      { state: nextState, seq: 2, legalResult: buildLegalActionsResult() },
      { events: [], presentedEvents: [] },
    ));
    act(() => { vi.advanceTimersByTime(81); });
    const flights = layer.present.mock.calls
      .map(([spec]) => spec)
      .filter((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> => spec.kind === "flight");
    if (fate === "priority") {
      expect(flights).toHaveLength(1);
      expect(flights[0]).toMatchObject({
        snapshotSeq: 1, objectId: 11, route: { from: "Library", to: "Battlefield" },
      });
      expect(flights[0].board?.from).toMatchObject({ x: 30, y: 48 });
      expect(flights[0].board?.aim()).toMatchObject({ x: 320, y: 228, w: 40, h: 56 });
      expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(true);
      act(() => flights[0].board?.complete());
    } else {
      expect(flights).toEqual([]);
    }
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(false);
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(CardRevealBurst).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
  });

  function launchTimelyPileFlight() {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    const source = mountAnchor(container, "data-graveyard-pile", 0, 10, 20);
    const card = gameObjectFactory.withId(11).named("Llanowar Elves").creature(1, 1).params({
      printed_ref: { oracle_id: "68954295-54e3-4303-a6bc-fc4547a4e3a3", face_name: "Llanowar Elves" },
    });
    const before = card.params({ zone: "Graveyard", incarnation: 1, display_visible_to_viewer: true }).build();
    const after = { ...before, zone: "Battlefield" as const, incarnation: 2 };
    const pre = buildGameState({ objects: buildObjectMap(before), battlefield: [] });
    const post = buildGameState({ objects: buildObjectMap(after), battlefield: [11] });
    const event = { type: "ZoneChanged", data: {
      object_id: 11, from: "Graveyard", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    useGameStore.setState({ gameState: pre });
    currentSnapshot.set(11, source.getBoundingClientRect());
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    commitPresentedState([event]);
    const tile = mountAnchor(container, "data-permanent-card", 11, 300, 200);
    tile.dataset.objectId = "11";
    tile.dataset.objectIncarnation = "2";
    act(() => takeCardLanding(11, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
    act(() => { vi.advanceTimersByTime(161); });
    const offer = layer.present.mock.calls
      .map(([spec]) => spec)
      .find((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> =>
        spec.kind === "flight" && spec.objectId === 11 && spec.board !== undefined);
    const board = offer?.board;
    if (!board) throw new Error("expected a timely board flight");
    return { board, post, objectId: 11 };
  }

  it.each([
    ["only priority changes", "priority"],
    ["the face is withdrawn on the same incarnation", "face"],
    ["visibility is withdrawn on the same incarnation", "hidden"],
  ] as const)("keeps a timely New pile flight running or settles its veil on a later commit (%s)", (_label, fate) => {
    const { board, post, objectId } = launchTimelyPileFlight();
    const host: EffectHost = {
      scene: new Scene(),
      backTexture: new Texture(),
      placeholderTexture: new Texture(),
      canvasOrigin: () => new DOMRect(0, 0, 10000, 10000),
    };
    const flight = createCardFlight(host, {
      objectId,
      route: { from: "Graveyard", to: "Battlefield", ownerId: 0 },
      from: restingState(board.from, "none", false),
      front: null,
      back: host.backTexture,
      flip: "none",
      pace: 1,
      delayMs: 0,
      wash: null,
      rest: null,
      tier: "reduced",
      board,
      aim: () => {
        const pose = board.aim();
        return pose ? { kind: "provisional", el: null, pose } : { kind: "hold" };
      },
      committed: () => true,
      onRelease: (reason) => {
        if (reason === "land") board.complete();
      },
    });
    const now = Math.max(performance.now(), board.timing?.leaveAtMs ?? 0);
    try {
      expect(document.querySelector("[data-board-card-still]")).not.toBeNull();
      expect(board.aim()).not.toBeNull();
      act(() => { expect(flight.update(now)).toBe(true); });
      expect(document.querySelector("[data-board-card-still]")).toBeNull();
      expect(flightVeilCovers(useAnimationStore.getState(), objectId, "Battlefield")).toBe(true);
      const current = post.objects[objectId]!;
      const changed: GameObject = fate === "face"
        ? { ...current, face_down: true, face_down_cause: "TurnedFaceDown", display_visible_to_viewer: true,
            card_types: { supertypes: [], core_types: ["Creature", "Artifact"], subtypes: ["Cyberman"] },
            power: 2, toughness: 2, base_power: 2, base_toughness: 2, mana_cost: { type: "NoCost" },
            color: [], base_color: [], keywords: [], base_keywords: [], abilities: [] }
        : fate === "hidden" ? { ...current, display_visible_to_viewer: false } : current;
      const nextState: GameState = {
        ...post,
        objects: buildObjectMap(...Object.values(post.objects).map((obj) => obj.id === objectId ? changed : obj)),
        priority_player: 1,
        waiting_for: { type: "Priority", data: { player: 1 } },
      };
      act(() => useGameStore.getState().commitEngineSnapshot(
        { state: nextState, seq: 2, legalResult: buildLegalActionsResult() },
        { events: [], presentedEvents: [] },
      ));
      if (fate === "priority") {
        expect(board.signal.aborted).toBe(false);
        act(() => { expect(flight.update(now + 16)).toBe(true); });
        expect(flightVeilCovers(useAnimationStore.getState(), objectId, "Battlefield")).toBe(true);
      } else {
        expect(board.signal.aborted).toBe(true);
        act(() => { expect(flight.update(now + 16)).toBe(false); });
        expect(flightVeilCovers(useAnimationStore.getState(), objectId, "Battlefield")).toBe(false);
      }
    } finally {
      act(() => flight.dispose(false));
      host.backTexture?.dispose();
      host.placeholderTexture.dispose();
      act(() => discardPresentationTail(1));
    }
  });

  it("releases a Classic pile arrival's veil and arc when the manifested card turns face up on the same incarnation", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    classic.render = true;
    layer.supported = false;
    const { container } = render(<div />);
    mountAnchor(container, "data-library-pile", 1, 10, 20);

    // Soul Summons manifests seat 1's Glacial Stalker. Seat 0 is the observer:
    // it sees the redacted face-down body until seat 1 holds priority and turns
    // its own manifested card face up.
    const hidden = gameObjectFactory.withId(X).ownedBy(1).named("Hidden Card").params({
      zone: "Library", incarnation: 1, face_down: true, display_visible_to_viewer: false,
      printed_ref: null, card_types: { supertypes: [], core_types: [], subtypes: [] },
      power: null, toughness: null, base_power: null, base_toughness: null,
      mana_cost: { type: "NoCost" }, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [],
    }).build();
    const manifested = gameObjectFactory.withId(X).ownedBy(1).named("Hidden Card").creature(2, 2)
      .onBattlefield().params({
        incarnation: 2, face_down: true, face_down_cause: "Manifest", display_visible_to_viewer: false,
        printed_ref: null, card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
        mana_cost: { type: "NoCost" }, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [],
      }).build();
    const turnedUp = gameObjectFactory.withId(X).ownedBy(1).named("Glacial Stalker").creature(4, 5).colored("Blue")
      .onBattlefield().params({
        incarnation: 2, face_down: false, display_visible_to_viewer: true,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elemental"] },
        mana_cost: { type: "Cost", shards: ["Blue"], generic: 5 },
        printed_ref: { oracle_id: "49d06291-c8cb-4e22-b178-d0598582b2ee", face_name: "Glacial Stalker" },
      }).build();
    const arrival = { type: "ZoneChanged", data: {
      object_id: X, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const pre = buildGameState({ objects: buildObjectMap(hidden), battlefield: [] });
    const post = buildGameState({ objects: buildObjectMap(manifested), battlefield: [X] });
    useGameStore.setState({ gameState: pre });
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([arrival], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    commitPresentedState([arrival]);
    const tile = mountAnchor(container, "data-permanent-card", X, 300, 200);
    tile.dataset.objectId = String(X);
    tile.dataset.objectIncarnation = "2";
    act(() => takeCardLanding(X, 2, useGameStore.getState().gameSessionGeneration, 1, tile));
    act(() => { vi.advanceTimersToNextFrame(); });
    const arc = document.querySelector('[data-board-card-flight="resolve-permanent"]');
    expect(arc).toBeVisible();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);

    const priority: GameState = { ...post, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    act(() => useGameStore.getState().commitEngineSnapshot(
      { state: priority, seq: 2, legalResult: buildLegalActionsResult() },
      { events: [], presentedEvents: [] },
    ));
    expect(document.querySelector('[data-board-card-flight="resolve-permanent"]')).toBe(arc);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);

    const turn: GameEvent = { type: "TurnedFaceUp", data: { object_id: X, incarnation: 2, zone: "Battlefield" } };
    act(() => useGameStore.getState().commitEngineSnapshot(
      { state: { ...priority, objects: buildObjectMap(turnedUp) }, seq: 3, legalResult: buildLegalActionsResult() },
      { events: [turn], presentedEvents: [turn] },
    ));
    expect(tile).toBeInTheDocument();
    expect(arc).not.toBeInTheDocument();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    act(() => discardPresentationTail(1));
  });

  it("rings the open drawer's visible representative once for a New pile arrival, with no obscured inline cue", () => {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    const source = mountAnchor(container, "data-library-pile", 0, 10, 20);
    const ids = [7, 8, 9, 10, 11];
    const forest = gameObjectFactory.named("Forest").land();
    const before = ids.map((id) => forest.withId(id).params({
      zone: id === 11 ? "Library" : "Battlefield", incarnation: 1, display_visible_to_viewer: true,
    }).build());
    const after = before.map((obj): GameObject => obj.id === 11
      ? { ...obj, zone: "Battlefield", incarnation: 2 } : obj);
    const pre = buildGameState({ objects: buildObjectMap(...before), battlefield: ids.filter((id) => id !== 11) });
    const post = buildGameState({ objects: buildObjectMap(...after), battlefield: ids });
    const event = { type: "ZoneChanged", data: {
      object_id: 11, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    useGameStore.setState({ gameState: pre });
    currentSnapshot.set(11, source.getBoundingClientRect());
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    commitPresentedState([event]);
    const inline = mountAnchor(container, "data-permanent-card", ids[0], 300, 200);
    inline.dataset.objectId = String(ids[0]);
    inline.dataset.objectIncarnation = "1";
    inline.dataset.groupedIds = ids.join(" ");
    inline.dataset.groupedOccurrences = after.map((obj) => `${obj.id}:${obj.incarnation}`).join(" ");
    const drawer = document.createElement("div");
    drawer.setAttribute("role", "dialog");
    drawer.dataset.battlefieldDrawer = "right";
    container.append(drawer);
    const drawerCopy = mountAnchor(drawer, "data-permanent-card", ids[0], 500, 100);
    drawerCopy.dataset.objectId = String(ids[0]);
    drawerCopy.dataset.objectIncarnation = "1";
    drawerCopy.dataset.groupedIds = ids.join(" ");
    drawerCopy.dataset.groupedOccurrences = inline.dataset.groupedOccurrences;
    act(() => { vi.advanceTimersByTime(161); });
    const rings = drawerCopy.querySelectorAll<HTMLElement>("[data-arrival-flash]");
    expect(rings).toHaveLength(1);
    expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(1);
    expect(inline.querySelector("[data-arrival-flash]")).toBeNull();
    expect(rings[0]?.parentElement).toBe(drawerCopy);
    expect(rings[0]?.style.pointerEvents).toBe("none");
    expect(rings[0]?.style.zIndex).toBe("40");
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(layer.present).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(11)).toBe(false);
  });

  function commitGroupedFifthForest() {
    vi.useFakeTimers();
    layer.supported = true;
    const { container } = render(<div />);
    const source = mountAnchor(container, "data-library-pile", ARRIVAL_AI, 10, 20);
    // Nature's Lore: "Search your library for a Forest card, put that card onto the battlefield, then shuffle."
    // Isolate the move after the opponent selected the fifth Forest, before the shuffle.
    const ids = [7, 8, 9, 10, 11];
    const forest = arrivalForest.ownedBy(ARRIVAL_AI);
    const grouped = ids.slice(0, 4).map((id) => forest.withId(id).onBattlefield().params({ incarnation: 1 }).build());
    const fifth = forest.withId(11);
    const pre = arrivalTurn.withPlayers(ARRIVAL_HOST, { id: ARRIVAL_AI, library: [11] })
      .withObjects(...grouped, fifth.inLibrary().params({ incarnation: 1, display_visible_to_viewer: false }).build()).build();
    const post = arrivalTurn.withPlayers(ARRIVAL_HOST, ARRIVAL_AI)
      .withObjects(...grouped, fifth.onBattlefield().params({ incarnation: 2, entered_battlefield_turn: ARRIVAL_TURN }).build()).build();
    const event = { type: "ZoneChanged", data: {
      object_id: 11, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    useGameStore.setState({ gameState: pre });
    currentSnapshot.set(11, source.getBoundingClientRect());
    useAnimationStore.getState().setAnimationNewState(post);
    useAnimationStore.getState().enqueueSteps(normalizeEvents([event], {
      preEventState: pre, postEventState: post, positions: capturePositionSnapshot(),
    }), 1);
    renderOverlay();
    commitPresentedState([event]);
    const representative = mountAnchor(container, "data-permanent-card", ids[0], 300, 200);
    representative.dataset.objectId = String(ids[0]);
    representative.dataset.objectIncarnation = "1";
    representative.dataset.groupedIds = ids.join(" ");
    representative.dataset.groupedOccurrences = ids.map((id) => `${id}:${id === 11 ? 2 : 1}`).join(" ");
    return { container, ids, representative };
  }

  function launchGroupedFifthForestFlight() {
    const { container, ids, representative } = commitGroupedFifthForest();
    // No claim: the covered fifth Forest must resolve from the timeout's representative.
    act(() => { vi.advanceTimersByTime(161); });
    const offer = layer.present.mock.calls
      .map(([spec]) => spec)
      .find((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> => spec.kind === "flight" && spec.objectId === 11);
    expect(offer?.board).toBeDefined();
    expect(offer?.board?.aim()).toMatchObject({ x: 320, y: 228 });
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(true);
    return { container, ids, representative, offer };
  }

  it.each([
    ["full", "visible"], ["full", "clipped"], ["full", "clipped during travel"],
    ["minimal", "visible"], ["minimal", "clipped"],
  ] as const)("aims Nature's Lore at the grouped Forest only through the opponent rows scrollport (%s, %s)", (quality, position) => {
    usePreferencesStore.setState({ vfxQuality: quality });
    const { container, representative } = commitGroupedFifthForest();
    const rows = document.createElement("div");
    rows.dataset.opponentRowsScroller = "";
    rows.getBoundingClientRect = () => new DOMRect(200, 80, 400, 200);
    container.append(rows);
    rows.append(representative);
    const clip = () => {
      representative.getBoundingClientRect = () => new DOMRect(300, 300, 40, 56);
      expect(representative.getBoundingClientRect().bottom).toBeLessThan(window.innerHeight);
    };
    if (position === "clipped") clip();
    act(() => { vi.advanceTimersByTime(161); });
    const flights = layer.present.mock.calls.map(([spec]) => spec)
      .filter((spec): spec is Extract<CardVfxSpec, { kind: "flight" }> => spec.kind === "flight");
    if (quality === "full" && position !== "clipped") {
      expect(flights).toHaveLength(1);
      const [offer] = flights;
      expect(offer).toMatchObject({ objectId: 11, route: { from: "Library", to: "Battlefield" } });
      expect(offer.board?.aim()).toMatchObject({ x: 320, y: 228, w: 40, h: 56 });
      if (position === "clipped during travel") {
        releaseFlightThroughCardFlight(offer, () => {
          clip();
          expect(offer.board?.aim()).toBeNull();
        });
      } else act(() => offer.board?.complete());
    } else expect(flights).toEqual([]);
    const rings = quality === "minimal" && position === "visible" ? 1 : 0;
    expect(representative.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
    expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(rings);
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(false);
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(CardRevealBurst).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    act(() => discardPresentationTail(1));
  });

  it("follows a launched grouped arrival to the entrant's own tile after the pile expands", () => {
    const { container, ids, representative, offer } = launchGroupedFifthForestFlight();
    representative.remove();
    // A detached node has no layout box in the browser.
    representative.getBoundingClientRect = () => new DOMRect(0, 0, 0, 0);
    ids.slice(0, 4).forEach((id, index) => {
      const tile = mountAnchor(container, "data-permanent-card", id, 120 + index * 75, 260);
      tile.dataset.objectId = String(id);
      tile.dataset.objectIncarnation = "1";
    });
    const entrant = mountAnchor(container, "data-permanent-card", 11, 420, 260);
    entrant.dataset.objectId = "11";
    entrant.dataset.objectIncarnation = "2";
    expect(offer?.board?.aim()).toMatchObject({ x: 440, y: 288, w: 40, h: 56 });
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(true);
    act(() => { offer?.board?.complete(); });
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(false);
    act(() => discardPresentationTail(1));
  });

  it("follows a launched grouped arrival to the entrant's own tile when the representative remains as another card", () => {
    const { container, ids, representative, offer } = launchGroupedFifthForestFlight();
    representative.dataset.groupedIds = String(ids[0]);
    representative.dataset.groupedOccurrences = `${ids[0]}:1`;
    const entrant = mountAnchor(container, "data-permanent-card", 11, 420, 260);
    entrant.dataset.objectId = "11";
    entrant.dataset.objectIncarnation = "2";
    expect(offer?.board?.aim()).toMatchObject({ x: 440, y: 288, w: 40, h: 56 });
    act(() => { offer?.board?.complete(); });
    expect(flightVeilCovers(useAnimationStore.getState(), 11, "Battlefield")).toBe(false);
    act(() => discardPresentationTail(1));
  });

  it("releases an ordinary Forest arrival onto the real Collapse Lands launcher", () => {
    vi.useFakeTimers();
    layer.supported = true;
    const { collapseLands } = usePreferencesStore.getState();
    usePreferencesStore.setState({ collapseLands: "off" });
    const card = gameObjectFactory.withId(X).named("Forest").land();
    const before = card.params({ zone: "Library", incarnation: 1, display_visible_to_viewer: false }).build();
    const after = card.onBattlefield().params({ incarnation: 2, display_visible_to_viewer: true }).build();
    const event = { type: "ZoneChanged", data: {
      object_id: X, from: "Library", to: "Battlefield", record: { entered_incarnation: 2 },
    } } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-library-pile", 0, 10, 20);
    seed(event, before, after, (preEventState, postEventState) =>
      normalizeEvents([event], { preEventState, postEventState, positions: capturePositionSnapshot() }));
    renderOverlay();
    commitPresentedState([event]);

    // Supply boxes only; the real row mounts, claims, and replaces its own tile.
    const cardSelector = `[data-permanent-card="${X}"]`;
    const summarySelector = `[data-zone-summary] > button[data-grouped-ids~="${X}"]`;
    const getRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.isConnected && this.matches(cardSelector)) return new DOMRect(300, 200, 40, 56);
      if (this.isConnected && this.matches(summarySelector)) return new DOMRect(360, 220, 80, 30);
      return getRect.call(this);
    });
    const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.getBoundingClientRect().width;
    });
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.getBoundingClientRect().height;
    });
    try {
      const groups = groupByName([after], undefined, undefined, undefined, false);
      const lands = render(<BattlefieldZoneOverflow groups={groups} zone="lands" side="left" />);
      const tile = lands.container.querySelector(cardSelector)!;
      expect(tile).toHaveAttribute("data-object-incarnation", "2");
      expect(tile).not.toHaveAttribute("data-grouped-ids");
      const offer = layer.present.mock.calls[0]?.[0];
      expect(offer).toMatchObject({ kind: "flight", route: { from: "Library", to: "Battlefield" } });
      expect(offer?.kind === "flight" && offer.board?.from).toMatchObject({ x: 30, y: 48 });
      expect(offer?.kind === "flight" && offer.board?.aim()).toMatchObject({ x: 320, y: 228 });
      releaseFlightThroughCardFlight(offer, () => usePreferencesStore.getState().setCollapseLands("on"));
      expect(tile).not.toBeInTheDocument();
      const launcher = screen.getByRole("button", { name: /open lands drawer/i });
      expect(launcher.querySelectorAll(":scope > [data-arrival-flash]")).toHaveLength(1);
      expect(tile.querySelector("[data-arrival-flash]")).toBeNull();
      expect(particles.summonBurst).not.toHaveBeenCalled();
      expect(CardRevealBurst).not.toHaveBeenCalled();
    } finally {
      act(() => {
        discardPresentationTail(1);
        usePreferencesStore.setState({ collapseLands });
      });
      width.mockRestore();
      height.mockRestore();
      rect.mockRestore();
    }
  });

  it.each(["summary", "drawer"] as const)(
    "settles a launched grouped arrival on one visible %s cue when its representative is replaced mid-flight",
    (anchorKind) => {
      const { container, representative, offer } = launchGroupedFifthForestFlight();
      releaseFlightThroughCardFlight(offer, () => {
        representative.remove();
        representative.getBoundingClientRect = () => new DOMRect();
        if (anchorKind === "summary") {
          container.dataset.zoneSummary = "lands";
          const summary = document.createElement("button");
          summary.dataset.groupedIds = "7 8 9 10 11";
          summary.getBoundingClientRect = () => new DOMRect(360, 220, 40, 56);
          Object.defineProperty(summary, "offsetWidth", { value: 40 });
          container.append(summary);
        } else {
          const drawer = document.createElement("div");
          drawer.setAttribute("role", "dialog");
          drawer.dataset.battlefieldDrawer = "right";
          container.append(drawer);
          const copy = mountAnchor(drawer, "data-permanent-card", 7, 500, 100);
          copy.dataset.objectId = "7";
          copy.dataset.objectIncarnation = "1";
          copy.dataset.groupedIds = representative.dataset.groupedIds;
          copy.dataset.groupedOccurrences = representative.dataset.groupedOccurrences;
        }
      });
      const selector = anchorKind === "summary" ? "[data-zone-summary] > button" : "[data-battlefield-drawer] [data-permanent-card]";
      expect(container.querySelectorAll(`${selector} > [data-arrival-flash]`)).toHaveLength(1);
      expect(representative.querySelector("[data-arrival-flash]")).toBeNull();
      expect(particles.summonBurst).not.toHaveBeenCalled();
      expect(CardRevealBurst).not.toHaveBeenCalled();
      act(() => discardPresentationTail(1));
    },
  );

  it("moves a grouped arrival's cue to the drawer copy when the drawer opens over the mounted representative", () => {
    const { container, ids, representative, offer } = launchGroupedFifthForestFlight();
    const drawer = document.createElement("div");
    drawer.setAttribute("role", "dialog");
    drawer.dataset.battlefieldDrawer = "right";
    const scroller = document.createElement("div");
    scroller.setAttribute("data-card-swing-clip", "");
    scroller.getBoundingClientRect = () => new DOMRect(480, 80, 160, 120);
    Object.defineProperties(scroller, {
      offsetWidth: { value: 160 }, offsetHeight: { value: 120 },
      clientWidth: { value: 160 }, clientHeight: { value: 120 },
    });
    drawer.append(scroller);
    // Visible control: the drawer copy intersects the real scrollport clip.
    const copy = mountAnchor(scroller, "data-permanent-card", ids[0], 500, 100);
    copy.dataset.objectId = String(ids[0]);
    copy.dataset.objectIncarnation = "1";
    copy.dataset.groupedIds = representative.dataset.groupedIds;
    copy.dataset.groupedOccurrences = representative.dataset.groupedOccurrences;
    // The drawer portal covers the inline representative without unmounting it.
    releaseFlightThroughCardFlight(offer, () => container.append(drawer));
    expect(representative.isConnected).toBe(true);
    expect(copy.querySelectorAll(":scope > [data-arrival-flash]")).toHaveLength(1);
    expect(representative.querySelector("[data-arrival-flash]")).toBeNull();
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(CardRevealBurst).not.toHaveBeenCalled();
    act(() => discardPresentationTail(1));
  });

  it("settles a grouped arrival without a cue when the open drawer copy is wholly clipped", () => {
    const { container, ids, representative, offer } = launchGroupedFifthForestFlight();
    const drawer = document.createElement("div");
    drawer.setAttribute("role", "dialog");
    drawer.dataset.battlefieldDrawer = "right";
    const scroller = document.createElement("div");
    scroller.setAttribute("data-card-swing-clip", "");
    scroller.getBoundingClientRect = () => new DOMRect(480, 80, 160, 120);
    Object.defineProperties(scroller, {
      offsetWidth: { value: 160 }, offsetHeight: { value: 120 },
      clientWidth: { value: 160 }, clientHeight: { value: 120 },
    });
    drawer.append(scroller);
    // Laid out inside the window, but wholly below the drawer scrollport clip.
    const copy = mountAnchor(scroller, "data-permanent-card", ids[0], 500, 300);
    copy.dataset.objectId = String(ids[0]);
    copy.dataset.objectIncarnation = "1";
    copy.dataset.groupedIds = representative.dataset.groupedIds;
    copy.dataset.groupedOccurrences = representative.dataset.groupedOccurrences;
    releaseFlightThroughCardFlight(offer, () => container.append(drawer));
    expect(representative.isConnected).toBe(true);
    expect(copy.querySelectorAll(":scope > [data-arrival-flash]")).toHaveLength(0);
    expect(representative.querySelector("[data-arrival-flash]")).toBeNull();
    expect(document.querySelectorAll("[data-arrival-flash]")).toHaveLength(0);
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(CardRevealBurst).not.toHaveBeenCalled();
    expect(castArcs()).toEqual([]);
    act(() => discardPresentationTail(1));
  });

  it("shifts a late commit's counter clock for both flights and its Classic fallback", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    layer.supported = true;
    const source = X + 1;
    const spell = elves.params({ zone: "Stack" }).build();
    const counter = gameObjectFactory.withId(source).named("Counterspell").instant()
      .params({ zone: "Stack", color: ["Blue"] }).build();
    const pre = buildGameState({
      objects: buildObjectMap(spell, counter),
      stack: [buildStackEntry({ id: X, source_id: X }), buildStackEntry({ id: source, source_id: source })],
    });
    const post = buildGameState({
      objects: buildObjectMap({ ...spell, zone: "Graveyard" }, { ...counter, zone: "Graveyard" }),
    });
    const cancelled = { type: "SpellCountered", data: { object_id: X, countered_by: source } } as const;
    const exits = [X, source].map((id): GameEvent => ({
      type: "ZoneChanged", data: { object_id: id, from: "Stack", to: "Graveyard" },
    }));
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 300, 200);
    mountAnchor(container, "data-stack-entry", source, 400, 200);
    mountAnchor(container, "data-graveyard-pile", 0, 150, 300);
    useGameStore.setState({ gameState: pre });
    const animation = useAnimationStore.getState();
    animation.setAnimationNewState(post);
    animation.enqueueSteps([
      { effects: [{ event: cancelled, duration: 400 }], duration: 400 },
      { effects: exits.map((event) => ({ event, duration: 500 })), duration: 500 },
    ], 1);
    const startedAt = performance.now();
    renderOverlay();
    act(() => vi.advanceTimersByTime(450));
    commitPresentedState([cancelled, ...exits]);
    const flights = layer.present.mock.calls.filter(([spec]) => spec.kind === "flight");
    const launchAt = startedAt + 450;
    const clockStart = startedAt + COUNTER_RIPPLE_MS;
    const lateBy = launchAt - clockStart;
    const deadline = clockStart + COUNTER_WASH_MS + lateBy;
    const victim = flights.find(([spec]) => spec.kind === "flight" && spec.objectId === X);
    expect(victim?.[0]).toMatchObject({ board: { timing: {
      leaveAtMs: deadline,
      wash: { startMs: launchAt, durationMs: COUNTER_WASH_MS, look: "water" },
    } } });
    expect(flights.find(([spec]) => spec.kind === "flight" && spec.objectId === source)?.[0])
      .toMatchObject({ board: { timing: { leaveAtMs: deadline } } });
    act(() => victim?.[1]());
    expect(castArcs().at(-1)?.board?.timing).toMatchObject({
      leaveAtMs: deadline, wash: { startMs: launchAt },
    });
  });

  it("keeps the counter clock's times exactly when the commit is on time", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    layer.supported = true;
    const source = X + 1;
    const spell = elves.params({ zone: "Stack" }).build();
    const counter = gameObjectFactory.withId(source).named("Counterspell").instant()
      .params({ zone: "Stack", color: ["Blue"] }).build();
    const pre = buildGameState({
      objects: buildObjectMap(spell, counter),
      stack: [buildStackEntry({ id: X, source_id: X }), buildStackEntry({ id: source, source_id: source })],
    });
    const post = buildGameState({
      objects: buildObjectMap({ ...spell, zone: "Graveyard" }, { ...counter, zone: "Graveyard" }),
    });
    const cancelled = { type: "SpellCountered", data: { object_id: X, countered_by: source } } as const;
    const exits = [X, source].map((id): GameEvent => ({
      type: "ZoneChanged", data: { object_id: id, from: "Stack", to: "Graveyard" },
    }));
    const events = [cancelled, ...exits];
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 300, 200);
    mountAnchor(container, "data-stack-entry", source, 400, 200);
    mountAnchor(container, "data-graveyard-pile", 0, 150, 300);
    useGameStore.setState({ gameState: pre });
    const animation = useAnimationStore.getState();
    animation.setAnimationNewState(post);
    animation.enqueueSteps([
      { effects: events.map((event) => ({ event, duration: 100 })), duration: 500 },
    ], 1);
    const startedAt = performance.now();
    renderOverlay();
    act(() => vi.advanceTimersByTime(100));
    commitPresentedState(events);
    const flights = layer.present.mock.calls.filter(([spec]) => spec.kind === "flight");
    const deadline = startedAt + COUNTER_RIPPLE_MS + COUNTER_WASH_MS;
    const victim = flights.find(([spec]) => spec.kind === "flight" && spec.objectId === X);
    expect(victim?.[0]).toMatchObject({ board: { timing: {
      leaveAtMs: deadline,
      wash: { startMs: startedAt + COUNTER_RIPPLE_MS, durationMs: COUNTER_WASH_MS, look: "water" },
    } } });
    expect(flights.find(([spec]) => spec.kind === "flight" && spec.objectId === source)?.[0])
      .toMatchObject({ board: { timing: { leaveAtMs: deadline } } });
  });

  it("starts the countered spell's wash at the offer when card VFX is unavailable", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    layer.supported = false;
    const source = X + 1;
    const spell = gameObjectFactory.withId(X).named("Lightning Bolt").instant()
      .params({ zone: "Stack", color: ["Red"] }).build();
    const counter = gameObjectFactory.withId(source).named("Counterspell").instant()
      .params({ zone: "Stack", color: ["Blue"] }).build();
    const pre = buildGameState({
      objects: buildObjectMap(spell, counter),
      stack: [buildStackEntry({ id: X, source_id: X }), buildStackEntry({ id: source, source_id: source })],
    });
    const post = buildGameState({
      objects: buildObjectMap({ ...spell, zone: "Graveyard" }, { ...counter, zone: "Graveyard" }),
    });
    const cancelled = { type: "SpellCountered", data: { object_id: X, countered_by: source } } as const;
    const exits = [X, source].map((id): GameEvent => ({
      type: "ZoneChanged", data: { object_id: id, from: "Stack", to: "Graveyard" },
    }));
    const events = [cancelled, ...exits];
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 300, 200);
    mountAnchor(container, "data-stack-entry", source, 400, 200);
    mountAnchor(container, "data-graveyard-pile", 0, 150, 300);
    useGameStore.setState({ gameState: pre });
    const animation = useAnimationStore.getState();
    animation.setAnimationNewState(post);
    animation.enqueueSteps([
      { effects: events.map((event) => ({ event, duration: 100 })), duration: 500 },
    ], 1);
    const startedAt = performance.now();
    renderOverlay();
    commitPresentedState(events);
    const victim = castArcs().find((arc) => arc.board?.objectId === X);
    expect(victim?.board?.timing).toMatchObject({
      leaveAtMs: startedAt + COUNTER_WASH_MS,
      wash: { startMs: startedAt, durationMs: COUNTER_WASH_MS },
    });
  });

  it("starts the countered spell's wash at the offer when the counter cannot be resolved from pre", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    layer.supported = true;
    const source = X + 1;
    const spell = gameObjectFactory.withId(X).named("Lightning Bolt").instant()
      .params({ zone: "Stack", color: ["Red"] }).build();
    const counter = gameObjectFactory.withId(source).named("Counterspell").instant()
      .params({ zone: "Stack", color: ["Blue"] }).build();
    const pre = buildGameState({
      objects: buildObjectMap(spell, counter),
      // Counterspell is not the resolving stack entry, so countered_by cannot resolve from pre.
      stack: [buildStackEntry({ id: X, source_id: X })],
    });
    const post = buildGameState({
      objects: buildObjectMap({ ...spell, zone: "Graveyard" }, { ...counter, zone: "Graveyard" }),
    });
    const cancelled = { type: "SpellCountered", data: { object_id: X, countered_by: source } } as const;
    const exits = [X, source].map((id): GameEvent => ({
      type: "ZoneChanged", data: { object_id: id, from: "Stack", to: "Graveyard" },
    }));
    const events = [cancelled, ...exits];
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 300, 200);
    mountAnchor(container, "data-stack-entry", source, 400, 200);
    mountAnchor(container, "data-graveyard-pile", 0, 150, 300);
    useGameStore.setState({ gameState: pre });
    const animation = useAnimationStore.getState();
    animation.setAnimationNewState(post);
    animation.enqueueSteps([
      { effects: events.map((event) => ({ event, duration: 100 })), duration: 500 },
    ], 1);
    const startedAt = performance.now();
    renderOverlay();
    commitPresentedState(events);
    const flights = layer.present.mock.calls.filter(([spec]) => spec.kind === "flight");
    const victim = flights.find(([spec]) => spec.kind === "flight" && spec.objectId === X);
    expect(victim?.[0]).toMatchObject({ board: { timing: {
      leaveAtMs: startedAt + COUNTER_WASH_MS,
      wash: { startMs: startedAt, durationMs: COUNTER_WASH_MS, look: "water" },
    } } });
    expect(layer.present.mock.calls.some(([spec]) => spec.kind === "ripple")).toBe(false);
  });

  it("the Classic renderer paints an in-progress wash and leaves at the original deadline", async () => {
    const { CastArcAnimation: ClassicArc } = await vi.importActual<{ CastArcAnimation: typeof CastArcAnimation }>("../CastArcAnimation.tsx");
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    const from = { x: 10, y: 20, w: 80, h: 112, angleDeg: 0 };
    const to = { ...from, x: 250 };
    const timing = { leaveAtMs: 200, wash: { startMs: 0, durationMs: 200, look: "water" as const } };
    act(() => vi.advanceTimersByTime(90));
    render(<ClassicArc mode="resolve-spell" snapshot={null} onComplete={() => {}} board={{
      objectId: X, snapshotSeq: 1, from, aim: () => to, accepts: () => true, stillThere: () => true, endFace: null, timing,
    }} />);
    act(() => vi.advanceTimersByTime(25));
    const card = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
    const start = card.style.transform;
    const gray = Number(/grayscale\(([^)]+)\)/.exec(card.style.filter)?.[1]);
    expect(gray).toBeGreaterThan(0.2);
    expect(gray).toBeLessThan(0.6);
    act(() => vi.advanceTimersByTime(75));
    expect(card.style.transform).toBe(start);
    act(() => vi.advanceTimersByTime(60));
    expect(card.style.transform).not.toBe(start);
  });

  it("continues a Classic board flight from the WebGL start time, not from zero", async () => {
    const { CastArcAnimation: ClassicArc } = await vi.importActual<{ CastArcAnimation: typeof CastArcAnimation }>("../CastArcAnimation.tsx");
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    const from = { x: 100, y: 100, w: 80, h: 112, angleDeg: 0 };
    const to = { ...from, x: 400 };
    const startedAtMs = performance.now() - BOARD_CAST_MS / 2;
    const onComplete = vi.fn();
    render(<ClassicArc mode="cast" snapshot={null} onComplete={onComplete} board={{
      objectId: X, snapshotSeq: 1, from, aim: () => to, accepts: () => true, stillThere: () => true, endFace: null,
      timing: { leaveAtMs: startedAtMs, startedAtMs },
    }} />);
    act(() => vi.advanceTimersByTime(16));
    const card = document.querySelector<HTMLElement>("[data-board-card-flight]")!;
    const translateX = Number(/translate\(([-\d.]+)px/.exec(card.style.transform)?.[1]);
    expect(translateX).toBeGreaterThan(150);
    act(() => vi.advanceTimersByTime(BOARD_CAST_MS / 2 + 10));
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("shows a still card at the start pose while WebGL loads its first frame", () => {
    layer.supported = true;
    seedCast();
    renderOverlay();
    expect(document.querySelector("[data-board-card-still]")).toBeNull();
    commitPresentedState();
    const still = document.querySelector<HTMLElement>("[data-board-card-still]");
    expect(still).not.toBeNull();
    expect(still?.style.width).toBe("63px");
    expect(still?.style.transform).toContain("translate(40px, 600px)");
    const offered = layer.present.mock.calls[0]?.[0];
    act(() => {
      if (offered?.kind === "flight") offered.board?.onFirstFrame?.();
    });
    expect(document.querySelector("[data-board-card-still]")).toBeNull();
    if (offered?.kind === "flight") act(() => offered.board?.complete());
  });

  it("removes the still card when WebGL falls back to Classic", () => {
    layer.supported = true;
    seedCast();
    renderOverlay();
    commitPresentedState();
    expect(document.querySelector("[data-board-card-still]")).not.toBeNull();
    act(() => layer.present.mock.calls[0]?.[1]());
    expect(document.querySelector("[data-board-card-still]")).toBeNull();
    expect(castArcs()).toHaveLength(1);
    act(() => castArcs()[0]?.onComplete());
  });

  it("offers a spell returned from the stack to the open mobile drawer on the drawer layer", () => {
    layer.supported = true;
    const drawer = document.createElement("div");
    drawer.setAttribute("data-draw-drawer-hand", "0");
    Object.defineProperty(drawer, "offsetWidth", { value: 400 });
    Object.defineProperty(drawer, "offsetHeight", { value: 300 });
    drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);
    document.body.append(drawer);
    useUiStore.setState({ mobileHandOpen: true });
    try {
      const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
      const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Hand" } } as const;
      const { container } = render(<div />);
      mountAnchor(container, "data-stack-entry", X, 40, 270);
      seed(exit, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
      renderOverlay();
      commitPresentedState([exit]);
      expect(layer.present).not.toHaveBeenCalled();
      expect(castArcs()[0]?.board?.layer).toBe("drawer");
      act(() => castArcs()[0]?.onComplete());
    } finally {
      drawer.remove();
      useUiStore.setState({ mobileHandOpen: false });
    }
  });

  it("offers a cast from the open mobile drawer to the drawer layer instead of WebGL", () => {
    layer.supported = true;
    const drawer = document.createElement("div");
    drawer.setAttribute("data-draw-drawer-hand", "0");
    const card = document.createElement("div");
    card.setAttribute("data-drawer-card", String(X));
    card.setAttribute("data-draw-hand-card", String(X));
    Object.defineProperty(card, "offsetWidth", { value: 63 });
    Object.defineProperty(card, "offsetHeight", { value: 88 });
    card.getBoundingClientRect = () => new DOMRect(100, 400, 63, 88);
    drawer.append(card);
    document.body.append(drawer);
    try {
      seedCast();
      renderOverlay();
      commitPresentedState();
      expect(layer.present).not.toHaveBeenCalled();
      expect(castArcs()).toHaveLength(1);
      expect(castArcs()[0]?.board?.layer).toBe("drawer");
      act(() => castArcs()[0]?.onComplete());
    } finally {
      drawer.remove();
    }
  });

  it("resolves a return's drawer layer at launch, after the drawer opens during the stack wait", () => {
    layer.supported = true;
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Hand" } } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(exit, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    renderOverlay();
    expect(castArcs()).toEqual([]);
    const drawer = document.createElement("div");
    drawer.setAttribute("data-draw-drawer-hand", "0");
    Object.defineProperty(drawer, "offsetWidth", { value: 400 });
    Object.defineProperty(drawer, "offsetHeight", { value: 300 });
    drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);
    const slot = document.createElement("div");
    slot.setAttribute("data-draw-hand-card", String(X));
    Object.defineProperty(slot, "offsetWidth", { value: 63 });
    Object.defineProperty(slot, "offsetHeight", { value: 88 });
    slot.getBoundingClientRect = () => new DOMRect(200, 400, 63, 88);
    drawer.append(slot);
    document.body.append(drawer);
    useUiStore.setState({ mobileHandOpen: true });
    try {
      commitPresentedState([exit]);
      expect(layer.present).not.toHaveBeenCalled();
      const request = castArcs()[0]?.board;
      expect(request?.layer).toBe("drawer");
      expect(request?.aim()).toMatchObject({ x: 231.5, y: 444, w: 63, h: 88 });
      act(() => castArcs()[0]?.onComplete());
    } finally {
      drawer.remove();
      useUiStore.setState({ mobileHandOpen: false });
    }
  });

  it("keeps a return above the open drawer with no board-hand or HUD fallback when its slot is absent", () => {
    layer.supported = true;
    const drawer = document.createElement("div");
    drawer.setAttribute("data-draw-drawer-hand", "0");
    Object.defineProperty(drawer, "offsetWidth", { value: 400 });
    Object.defineProperty(drawer, "offsetHeight", { value: 300 });
    drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);
    const boardHand = document.createElement("div");
    boardHand.setAttribute("data-hand-card", "");
    boardHand.setAttribute("data-object-id", String(X));
    Object.defineProperty(boardHand, "offsetWidth", { value: 63 });
    Object.defineProperty(boardHand, "offsetHeight", { value: 88 });
    boardHand.getBoundingClientRect = () => new DOMRect(300, 600, 63, 88);
    const hud = document.createElement("div");
    hud.setAttribute("data-player-hud", "0");
    Object.defineProperty(hud, "offsetWidth", { value: 200 });
    Object.defineProperty(hud, "offsetHeight", { value: 60 });
    hud.getBoundingClientRect = () => new DOMRect(100, 650, 200, 60);
    document.body.append(drawer, boardHand, hud);
    useUiStore.setState({ mobileHandOpen: true });
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Hand" } } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(exit, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    try {
      renderOverlay();
      commitPresentedState([exit]);
      expect(layer.present).not.toHaveBeenCalled();
      const request = castArcs()[0]?.board;
      expect(request?.layer).toBe("drawer");
      expect(request?.aim()).toBeNull();
      act(() => castArcs()[0]?.onComplete());
    } finally {
      drawer.remove();
      boardHand.remove();
      hud.remove();
      useUiStore.setState({ mobileHandOpen: false });
    }
  });

  function mountRemandDrawerReturn(initialGridTop: number) {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    layer.supported = true;
    classic.render = true;
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const remand = gameObjectFactory.withId(X + 1).named("Remand").instant()
      .params({ zone: "Stack", color: ["Blue"] }).build();
    const pre = buildGameState({
      objects: buildObjectMap(bolt.params({ zone: "Stack" }).build(), remand),
      stack: [
        buildStackEntry({ id: X, source_id: X }),
        buildStackEntry({ id: X + 1, source_id: X + 1 }),
      ],
    });
    const post = buildGameState({
      objects: buildObjectMap(bolt.params({ zone: "Hand" }).build(), { ...remand, zone: "Graveyard" }),
    });
    const cancelled = { type: "SpellCountered", data: { object_id: X, countered_by: X + 1 } } as const;
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Hand" } } as const;
    const events = [cancelled, exit];
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    useGameStore.setState({ gameState: pre });
    act(() => {
      const animation = useAnimationStore.getState();
      animation.setAnimationNewState(post);
      animation.enqueueSteps([
        { effects: events.map((event) => ({ event, duration: 500 })), duration: 500 },
      ], 1);
    });
    renderOverlay();

    let gridTop = initialGridTop;
    const drawer = document.createElement("div");
    drawer.setAttribute("data-draw-drawer-hand", "0");
    Object.defineProperty(drawer, "offsetWidth", { value: 400 });
    Object.defineProperty(drawer, "offsetHeight", { value: 500 });
    drawer.getBoundingClientRect = () => new DOMRect(0, gridTop, 400, 500);
    const slot = document.createElement("div");
    slot.setAttribute("data-draw-hand-card", String(X));
    Object.defineProperty(slot, "offsetWidth", { value: 63 });
    Object.defineProperty(slot, "offsetHeight", { value: 88 });
    slot.getBoundingClientRect = () => new DOMRect(200, gridTop + 100, 63, 88);
    drawer.append(slot);
    document.body.append(drawer);
    useUiStore.setState({ mobileHandOpen: true });

    return {
      events,
      moveDrawerTo: (top: number) => { gridTop = top; },
      close: () => {
        drawer.remove();
        useUiStore.setState({ mobileHandOpen: false });
      },
    };
  }

  it("keeps a Remand return above the opening drawer, waits at the origin, and lands in its slot", () => {
    const { events, moveDrawerTo, close } = mountRemandDrawerReturn(window.innerHeight + 50);
    try {
      expect(castArcs()).toEqual([]);
      commitPresentedState(events);
      const arc = castArcs().at(-1);
      expect(arc?.mode).toBe("stack-transfer");
      expect(arc?.board.layer).toBe("drawer");
      expect(arc?.board.aim()).toBeNull();

      act(() => { vi.advanceTimersToNextFrame(); });
      const flight = document.querySelector<HTMLElement>('[data-board-card-flight="stack-transfer"]');
      expect(flight?.style.zIndex).toBe(String(GAME_Z.mobileHandDrawer + 1));
      expect(flight?.style.visibility).toBe("visible");
      expect(flight?.style.transform).toContain("translate(40px, 270px)");
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

      // The grid is now visible, but the slot still hasn't entered the viewport.
      moveDrawerTo(window.innerHeight - 10);
      act(() => { vi.advanceTimersByTime(350); });
      expect(flight).toBeInTheDocument();
      expect(flight?.style.transform).toContain("translate(40px, 270px)");

      moveDrawerTo(300);
      expect(arc?.board.aim()).toMatchObject({ x: 231.5, y: 444, w: 63, h: 88 });
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(flight).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(1200); });
      expect(flight).not.toBeInTheDocument();
      expect(flight?.style.transform).toBe("translate(200px, 400px) rotate(0deg) scale(1, 1)");
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    } finally {
      close();
    }
  });

  it("keeps a Remand return in flight when the drawer is dragged offscreen and back", () => {
    const { events, moveDrawerTo, close } = mountRemandDrawerReturn(300);
    try {
      commitPresentedState(events);
      const arc = castArcs().at(-1);
      expect(arc?.board.layer).toBe("drawer");
      expect(arc?.board.aim()).toMatchObject({ x: 231.5, y: 444 });
      const flight = document.querySelector<HTMLElement>('[data-board-card-flight="stack-transfer"]')!;
      const origin = "translate(40px, 270px)";
      const positions: string[] = [];
      const recordFrame = () => {
        act(() => { vi.advanceTimersToNextFrame(); });
        positions.push(flight.style.transform.split(" rotate(")[0]);
      };
      const leaveAt = Math.max(performance.now(), arc?.board.timing?.leaveAtMs ?? 0);
      while (performance.now() < leaveAt + 48) recordFrame();
      expect(positions[0]).toBe(origin);
      const firstMovingFrame = positions.findIndex((position) => position !== origin);
      expect(firstMovingFrame).toBeGreaterThan(0);

      // Pull down far enough to hide the slot, but not the whole grid.
      moveDrawerTo(window.innerHeight - 10);
      expect(arc?.board.aim()).toBeNull();
      expect(arc?.board.waitForAim?.()).toBe(true);
      for (let frame = 0; frame < 3; frame++) recordFrame();
      expect(flight).toBeInTheDocument();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

      moveDrawerTo(320);
      expect(arc?.board.aim()).toMatchObject({ x: 231.5, y: 464 });
      const finishBy = leaveAt + boardFlightMs("stack-transfer") * (arc?.timeScale ?? 1) + 16;
      while (flight.isConnected && performance.now() < finishBy) recordFrame();

      expect(positions.slice(firstMovingFrame)).not.toContain(origin);
      expect(positions.at(-1)).toBe("translate(200px, 420px)");
      expect(flight).not.toBeInTheDocument();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    } finally {
      close();
    }
  });

  it.each([
    ["before it leaves the stack", 0],
    ["in flight", 48],
  ])("ends a Remand return on the next frame when the drawer is closed %s", (_when, travelledMs) => {
    const { events, close } = mountRemandDrawerReturn(300);
    try {
      commitPresentedState(events);
      const arc = castArcs().at(-1);
      expect(arc?.board.layer).toBe("drawer");
      const flight = document.querySelector<HTMLElement>('[data-board-card-flight="stack-transfer"]')!;
      const nextFrame = () => { act(() => { vi.advanceTimersToNextFrame(); }); };
      const leaveAt = Math.max(performance.now(), arc?.board.timing?.leaveAtMs ?? 0);
      nextFrame();
      while (travelledMs > 0 && performance.now() < leaveAt + travelledMs) nextFrame();
      expect(flight).toBeInTheDocument();
      expect(flight.style.transform.startsWith("translate(40px, 270px)")).toBe(travelledMs === 0);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

      act(() => { useUiStore.setState({ mobileHandOpen: false }); });
      expect(arc?.board.waitForAim?.()).toBe(false);
      nextFrame();

      expect(flight).not.toBeInTheDocument();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    } finally {
      close();
    }
  });

  it("keeps a return to an opponent's row on its clipped board layer even with the viewer's drawer open", () => {
    layer.supported = true;
    // Lightning Bolt controlled by seat 0, returned to its owner seat 1 by Remand.
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").ownedBy(1).controlledBy(0).instant();
    const exit = { type: "ZoneChanged", data: { object_id: X, from: "Stack", to: "Hand" } } as const;
    const row = document.createElement("div");
    row.setAttribute("data-opponent-hand", "1");
    Object.defineProperty(row, "offsetWidth", { value: 600 });
    row.getBoundingClientRect = () => new DOMRect(0, 0, 600, 120);
    const card = document.createElement("div");
    card.setAttribute("data-opponent-hand-card", String(X));
    Object.defineProperty(card, "offsetWidth", { value: 63 });
    Object.defineProperty(card, "offsetHeight", { value: 88 });
    card.getBoundingClientRect = () => new DOMRect(250, 20, 63, 88);
    row.append(card);
    document.body.append(row);
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(exit, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    useUiStore.setState({ mobileHandOpen: true });
    try {
      renderOverlay();
      commitPresentedState([exit]);
      expect(layer.present).not.toHaveBeenCalled();
      const request = castArcs()[0]?.board;
      expect(request?.layer).toBe("board");
      expect(request?.opponentRow).toBe(true);
      expect(request?.aim()).toMatchObject({ x: 281.5, y: 64, w: 63, h: 88 });
      act(() => castArcs()[0]?.onComplete());
    } finally {
      row.remove();
      useUiStore.setState({ mobileHandOpen: false });
    }
  });

  it("keeps a Remand-style return in flight when the hand surface changes", () => {
    const { events, close } = mountRemandDrawerReturn(300);
    try {
      commitPresentedState(events);
      const arc = castArcs().at(-1);
      expect(arc?.board.flight?.returnsCancelledCast).toBeUndefined();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
      const flight = document.querySelector<HTMLElement>('[data-board-card-flight="stack-transfer"]');
      expect(flight).not.toBeNull();

      act(() => { cancelDrawFlights(); });

      expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).toBe(flight);
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
      act(() => castArcs().at(-1)?.onComplete());
      expect(flight).not.toBeInTheDocument();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    } finally {
      close();
    }
  });

  it("offers a bounced Grizzly Bears to CardVfx as an ordinary hand flight", () => {
    layer.supported = true;
    const bears = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2);
    const bounce = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Hand" } } as const;
    seed(bounce, bears.onBattlefield().build(), bears.inHand().build());
    renderOverlay();
    commitPresentedState([bounce]);

    const offered = layer.present.mock.calls[0]?.[0];
    expect(offered).toMatchObject({ kind: "flight", route: { from: "Battlefield", to: "Hand" } });
    expect(offered?.kind === "flight" && offered.returnsCancelledCast).toBeUndefined();
    expect(castArcs()).toEqual([]);
  });

  it("cuts a cancelled cast return and releases its veil when the hand surface changes", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    layer.supported = false;
    classic.render = true;
    useUiStore.setState({ mobileHandOpen: false });
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const cancelled = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    const fan = document.createElement("div");
    fan.setAttribute("data-draw-hand", "0");
    const slot = document.createElement("div");
    slot.setAttribute("data-draw-hand-card", String(X));
    Object.defineProperty(slot, "offsetWidth", { value: 63 });
    Object.defineProperty(slot, "offsetHeight", { value: 88 });
    slot.getBoundingClientRect = () => new DOMRect(120, 520, 63, 88);
    fan.append(slot);
    container.append(fan);
    seed(cancelled, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    renderOverlay();
    commitPresentedState([cancelled]);

    expect(castArcs().at(-1)?.board.flight?.returnsCancelledCast).toBe(true);
    expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

    act(() => { cancelDrawFlights(); });

    expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("keeps a spectator from interrupting a seat-0 cancelled cast return", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    layer.supported = false;
    classic.render = true;
    useUiStore.setState({ mobileHandOpen: false });
    useMultiplayerStore.setState({ isSpectator: true });
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").instant();
    const cancelled = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    const fan = document.createElement("div");
    fan.setAttribute("data-draw-hand", "0");
    const slot = document.createElement("div");
    slot.setAttribute("data-draw-hand-card", String(X));
    Object.defineProperty(slot, "offsetWidth", { value: 63 });
    Object.defineProperty(slot, "offsetHeight", { value: 88 });
    slot.getBoundingClientRect = () => new DOMRect(120, 520, 63, 88);
    fan.append(slot);
    container.append(fan);
    seed(cancelled, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    try {
      renderOverlay();
      commitPresentedState([cancelled]);

      expect(castArcs().at(-1)?.board.flight?.returnsCancelledCast).toBe(true);
      // A spectator sees seat 0's hand but does not own it: the flight takes
      // the plain full veil, not the interruptible own-hand scope.
      expect(useAnimationStore.getState().flightVeilScopes.get(X)).toEqual(new Set(["all"]));
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

      act(() => { cancelDrawFlights(); });

      const flight = document.querySelector('[data-board-card-flight="stack-transfer"]');
      expect(flight).not.toBeNull();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
      act(() => castArcs().at(-1)?.onComplete());
      expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).toBeNull();
      expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
    } finally {
      useMultiplayerStore.setState({ isSpectator: false });
    }
  });

  it("keeps an opponent's cancelled cast return to their hand in flight when the hand surface changes", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    layer.supported = false;
    classic.render = true;
    useUiStore.setState({ mobileHandOpen: false });
    const bolt = gameObjectFactory.withId(X).named("Lightning Bolt").ownedBy(1).controlledBy(0).instant();
    const cancelled = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Hand" },
    } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(cancelled, bolt.params({ zone: "Stack" }).build(), bolt.params({ zone: "Hand" }).build());
    renderOverlay();
    commitPresentedState([cancelled]);

    expect(castArcs().at(-1)?.board.flight?.returnsCancelledCast).toBe(true);
    expect(castArcs().at(-1)?.board.flight?.route).toMatchObject({ to: "Hand", ownerId: 1 });
    const flight = document.querySelector('[data-board-card-flight="stack-transfer"]');
    expect(flight).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);

    act(() => { cancelDrawFlights(); });

    expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).toBe(flight);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
    act(() => castArcs().at(-1)?.onComplete());
    expect(flight).not.toBeInTheDocument();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
  });

  it("keeps a cancelled flashback return to the graveyard in flight when the hand surface changes", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
    layer.supported = false;
    classic.render = true;
    useUiStore.setState({ mobileHandOpen: false });
    // CR 702.34: Think Twice ({1}{U} Instant, "Draw a card. Flashback {2}{U}")
    // cast with flashback from the graveyard, then cancelled before it resolves.
    const flashback = { Flashback: { type: "Mana", data: { type: "Cost", shards: ["Blue"], generic: 2 } } };
    const thinkTwice = gameObjectFactory.withId(X)
      .named("Think Twice")
      .instant()
      .withCost(["Blue"], 1)
      .params({ keywords: [flashback], base_keywords: [flashback] });
    const cancelled = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: X, returned_to: "Graveyard" },
    } as const;
    const { container } = render(<div />);
    mountAnchor(container, "data-stack-entry", X, 40, 270);
    seed(cancelled, thinkTwice.params({ zone: "Stack" }).build(), thinkTwice.params({ zone: "Graveyard" }).build());
    renderOverlay();
    commitPresentedState([cancelled]);

    expect(castArcs().at(-1)?.board.flight?.returnsCancelledCast).toBe(true);
    expect(castArcs().at(-1)?.board.flight?.route).toMatchObject({ to: "Graveyard" });
    const flight = document.querySelector('[data-board-card-flight="resolve-spell"]');
    expect(flight).not.toBeNull();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(true);

    act(() => { cancelDrawFlights(); });

    expect(document.querySelector('[data-board-card-flight="resolve-spell"]')).toBe(flight);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(true);
    act(() => castArcs().at(-1)?.onComplete());
    expect(flight).not.toBeInTheDocument();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(false);
  });

  it("draws drawer-layer flights above the closing drawer and keeps board flights on their layer", async () => {
    const { CastArcAnimation: ClassicArc } = await vi.importActual<{ CastArcAnimation: typeof CastArcAnimation }>("../CastArcAnimation.tsx");
    const from = { x: 100, y: 100, w: 80, h: 112, angleDeg: 0 };
    const to = { ...from, x: 400 };
    const common = { objectId: X, snapshotSeq: 1, from, aim: () => to, accepts: () => true, stillThere: () => true, endFace: null };
    const view = render(<ClassicArc mode="cast" snapshot={null} onComplete={() => {}} board={{
      ...common, layer: "drawer",
    }} />);
    expect(document.querySelector<HTMLElement>("[data-board-card-flight]")?.style.zIndex)
      .toBe(String(GAME_Z.mobileHandDrawer + 1));
    view.unmount();
    render(<ClassicArc mode="cast" snapshot={null} onComplete={() => {}} board={common} />);
    expect(document.querySelector<HTMLElement>("[data-board-card-flight]")?.style.zIndex).toBe("46");
  });
});

describe("AnimationOverlay step timing under both styles", () => {
  it.each(["webgl", "classic"] as const)("V3-7: a 500 ms cast step under %s advances at 500 ms, not before", (style) => {
    vi.useFakeTimers();
    usePreferencesStore.setState({ cardAnimationStyle: style });
    layer.supported = true;
    seedCast();

    renderOverlay();
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    expect(castArcs()).toEqual([]);

    act(() => {
      vi.advanceTimersByTime(499);
    });
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });
});

describe("pending cast hold", () => {
  it("hands off the targeted card between the stack and the held copy on live OS preference changes", () => {
    const media = Object.assign(new EventTarget(), { matches: false });
    vi.stubGlobal("matchMedia", () => media);
    const waiting = targetSelectionWaitingForFactory.withData({ pending_cast: buildPendingCast({ object_id: X }) }).build();
    const pending = { ...pendingCastState(elves.inHand().build()), waiting_for: waiting };
    useGameStore.setState({ gameState: pending, waitingFor: waiting });
    const { result } = renderHook(useStillPendingCast);
    renderOverlay();
    const held = () => document.querySelector(`[data-pending-cast-hold="${X}"]`);
    expect(result.current).toBeNull();
    expect(Number((held() as HTMLElement).style.zIndex)).toBeLessThan(GAME_Z.dialogHost);

    act(() => {
      media.matches = true;
      media.dispatchEvent(new Event("change"));
    });
    expect(result.current).toBe(X);
    expect(held()).toBeNull();

    act(() => {
      media.matches = false;
      media.dispatchEvent(new Event("change"));
    });
    expect(result.current).toBeNull();
    expect(held()).not.toBeNull();
  });

  it("keeps the hand and the held copy agreed when motion was reduced at mount", () => {
    vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false }));
    motion.reduced = true; // Framer's mount-time result doesn't follow OS changes.
    const waiting = targetSelectionWaitingForFactory.withData({ pending_cast: buildPendingCast({ object_id: X }) }).build();
    useGameStore.setState({ gameState: { ...pendingCastState(elves.inHand().build()), waiting_for: waiting }, waitingFor: waiting });
    const { result } = renderHook(useStillPendingCast);
    renderOverlay();
    expect(result.current).toBe(X);
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).toBeNull();
  });

  it("keeps the engine's pending spell represented during payment, then clears it on session change", () => {
    const pending = buildGameState({
      objects: buildObjectMap(elves.inHand().params({ display_visible_to_viewer: false }).build()),
      stack: [buildStackEntry({ id: X, source_id: X })],
      waiting_for: buildManaPaymentWaitingFor(),
      has_pending_cast: true,
      pending_cast: buildPendingCast({ object_id: X }),
      derived: {
        stack_entry_details: {
          [X]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
        },
      },
    });
    setGameStoreForTest({ gameState: pending });
    renderOverlay();
    expect(document.querySelector(`[data-pending-cast-hold="${X}"]`)).not.toBeNull();
    const hold = document.querySelector(`[data-pending-cast-hold="${X}"]`);
    expect(hold?.querySelector('[role="img"], img[alt]:not([alt=""])')).not.toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);

    act(() => useGameStore.setState((state) => ({
      gameState: null, gameSessionGeneration: state.gameSessionGeneration + 1,
    })));
    expect(document.querySelector("[data-pending-cast-hold]")).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it.each(["reduced motion", "speed zero"] as const)("clears a live announcement flight and its held card at %s", (mode) => {
    const media = Object.assign(new EventTarget(), { matches: false });
    vi.stubGlobal("matchMedia", () => media);
    layer.supported = true;
    const pre = elves.inHand().build();
    const announcement = { type: "StackPushed", data: { object_id: X } } as const;
    seed(announcement, pre, pre);
    useAnimationStore.getState().setAnimationNewState(pendingCastState(pre));
    renderOverlay();
    commitPresentedState([announcement]);
    const flight = layer.present.mock.calls[0]?.[0];
    expect(flight).toMatchObject({ board: { mode: "cast" } });
    expect(document.querySelector("[data-pending-cast-hold]")).toHaveStyle({ visibility: "hidden" });
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(true);

    act(() => {
      if (mode === "speed zero") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      else {
        media.matches = true;
        media.dispatchEvent(new Event("change"));
      }
    });
    expect(flight?.kind === "flight" && flight.board?.signal.aborted).toBe(true);
    expect(document.querySelector("[data-pending-cast-hold]")).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("does not invent a return flight when a pending cast clears without an engine event", () => {
    const object = elves.inHand().params({ display_visible_to_viewer: true, incarnation: 4 }).build();
    const hand = stateWith(object);
    const pending = {
      ...hand,
      stack: [buildStackEntry({ id: X, source_id: X })],
      has_pending_cast: true,
      waiting_for: buildManaPaymentWaitingFor(),
      pending_cast: buildPendingCast({ object_id: X }),
      derived: {
        stack_entry_details: {
          [X]: { source_name: "Llanowar Elves", kind_label: "Spell", is_pending: true },
        },
      },
    };
    setGameStoreForTest({ gameState: pending });
    renderOverlay();
    expect(castArcs()).toEqual([]);

    act(() => useGameStore.setState({ gameState: hand, lastCommittedSeq: 1 }));
    expect(document.querySelector("[data-pending-cast-hold]")).toBeNull();
    expect(castArcs()).toEqual([]);
    expect(document.querySelector("[data-board-card-flight]")).toBeNull();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });
});

describe("AnimationOverlay combat blows", () => {
  const Y = 8;
  const hit = {
    type: "DamageDealt",
    data: { source_id: X, target: { Object: Y }, amount: 3, is_combat: true },
  } as const;

  function card(objectId: number, left: number) {
    const el = document.createElement("div");
    el.setAttribute("data-object-id", String(objectId));
    el.setAttribute("data-permanent-card", String(objectId));
    Object.defineProperty(el, "offsetWidth", { value: 63 });
    el.getBoundingClientRect = () => new DOMRect(left, 300, 63, 88);
    document.body.appendChild(el);
    return el;
  }

  function seedHit() {
    const bears = gameObjectFactory
      .withId(Y)
      .named("Grizzly Bears")
      .creature(2, 2)
      .onBattlefield()
      .params({ display_visible_to_viewer: true })
      .build();
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(elves.onBattlefield().build(), bears) }) });
      useAnimationStore.getState().enqueueSteps([{ effects: [{ event: hit, duration: 500 }], duration: 500 }], 1);
    });
  }

  const advance = (ms: number) =>
    act(() => {
      vi.advanceTimersByTime(ms);
    });

  beforeEach(() => {
    vi.useFakeTimers({
      toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
    });
  });

  afterEach(() => {
    document.body.replaceChildren();
  });

  it("V12-4: under the New style a slam's impact is the layer's blow, and the struck card's copy rocks back", () => {
    layer.supported = true;
    card(X, 40);
    const struck = card(Y, 400);
    seedHit();

    renderOverlay();

    const slam = { amount: 3, pace: 1, startMs: expect.any(Number), impactDelayMs: CARD_SLAM_FLIGHT_MS };
    expect(layer.present.mock.calls.map(([spec]) => spec)).toEqual([
      { kind: "blow", sourceId: X, target: { Object: Y }, impactPosition: { x: 431.5, y: 344 }, ...slam },
      {
        kind: "knockback",
        objectId: Y,
        face: expect.objectContaining({ objectId: Y, cardName: "Grizzly Bears" }),
        sourceId: X,
        owningStepMs: 500,
        ...slam,
      },
    ]);
    advance(CARD_SLAM_FLIGHT_MS + 60);
    expect(particles.slamImpact).not.toHaveBeenCalled();
    // The layer's copy rocks back in its place; the real card stays still.
    expect(struck.style.rotate || "").toBe("");
  });

  it("V12-4: a blow the layer cannot present runs the Classic particles, and the real card rocks back, as the slam lands", () => {
    layer.supported = true;
    layer.present.mockImplementation((_spec, classic) => classic());
    card(X, 40);
    const struck = card(Y, 400);
    seedHit();

    renderOverlay();

    advance(CARD_SLAM_FLIGHT_MS - 40);
    expect(particles.slamImpact).not.toHaveBeenCalled();
    expect(struck.style.rotate || "").toBe("");
    advance(80);
    expect(particles.slamImpact).toHaveBeenCalledTimes(1);
    expect(struck.style.rotate).not.toBe("");
    advance(CARD_KNOCKBACK_MS + 100);
    expect(struck.style.rotate).toBe("");
  });

  it("V16-5: a knockback the layer gives up after the slam has landed rocks the real card back then", () => {
    layer.supported = true;
    let giveUp = () => {};
    layer.present.mockImplementation((spec, classic) => {
      if (spec.kind === "knockback") giveUp = classic;
    });
    card(X, 40);
    const struck = card(Y, 400);
    seedHit();

    renderOverlay();

    advance(CARD_SLAM_FLIGHT_MS + 60);
    expect(struck.style.rotate || "").toBe("");
    act(() => giveUp());
    advance(60);
    expect(struck.style.rotate).not.toBe("");
  });

  it("V12-4: a flurry of hits on a player lands one blow with no one direction, else its Classic burst", () => {
    layer.supported = true;
    layer.present.mockImplementation((_spec, classic) => classic());
    const flurry: AnimationEvent = {
      type: "GroupedDamageFlurry",
      data: { player_id: 1, source_ids: [X], total_damage: 9, hit_count: 3 },
    };
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(elves.onBattlefield().build()) }) });
      useAnimationStore.getState().enqueueSteps([{ effects: [{ event: flurry, duration: 500 }], duration: 500 }], 1);
    });

    renderOverlay();

    const impactDelayMs = GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS;
    expect(layer.present.mock.calls.map(([spec]) => spec)).toEqual([
      { kind: "blow", sourceId: null, target: { Player: 1 }, amount: 9, pace: 1, startMs: expect.any(Number), impactDelayMs, awaited: expect.any(Function) },
    ]);
    advance(impactDelayMs + 10);
    expect(particles.playerDamage).toHaveBeenCalledTimes(1);
  });

  it("V12-4: the Classic style keeps today's slam: particles at the impact, no blow and no knockback", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    card(X, 40);
    const struck = card(Y, 400);
    seedHit();

    renderOverlay();

    advance(CARD_SLAM_FLIGHT_MS + 60);
    expect(layer.present).not.toHaveBeenCalled();
    expect(particles.slamImpact).toHaveBeenCalledTimes(1);
    expect(struck.style.rotate).toBeFalsy();
  });
});

describe("AnimationOverlay life changes", () => {
  function seedLife(effects: AnimationStep["effects"]) {
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(elves.onBattlefield().build()) }) });
      useAnimationStore.getState().enqueueSteps([{ effects, duration: 500 }], 1);
    });
  }

  const gained = { type: "LifeChanged", data: { player_id: 1, amount: 3 } } as const;

  it("V13-5: under the New style life gained is the layer's, with the heal particles as its Classic", () => {
    layer.supported = true;
    seedLife([{ event: gained, duration: 500 }]);

    renderOverlay();

    expect(layer.present.mock.calls.map(([spec]) => spec)).toEqual([{ kind: "life", playerId: 1, amount: 3, pace: 1 }]);
    expect(particles.healEffect).not.toHaveBeenCalled();
    act(() => layer.present.mock.calls[0][1]());
    expect(particles.healEffect).toHaveBeenCalledTimes(1);
  });

  it("V13-5: a loss damage already shows is not presented again", () => {
    layer.supported = true;
    const hit = { type: "DamageDealt", data: { source_id: X, target: { Player: 1 }, amount: 2, is_combat: false } } as const;
    const lost = { type: "LifeChanged", data: { player_id: 1, amount: -2, damage_source: X } } as const;
    seedLife([
      { event: hit, duration: 500 },
      { event: lost, duration: 500 },
    ]);

    renderOverlay();

    expect(layer.present.mock.calls.map(([spec]) => spec.kind)).not.toContain("life");
  });

  it("V13-5: a gain in a step where damage hits the same player is still the layer's", () => {
    vi.useFakeTimers();
    layer.supported = true;
    let impact: (() => void) | undefined;
    layer.present.mockImplementation((spec, _classic, onImpact) => {
      if (spec.kind === "damage") impact = onImpact;
    });
    const hit = { type: "DamageDealt", data: { source_id: X, target: { Player: 1 }, amount: 2, is_combat: false } } as const;
    seedLife([
      { event: hit, duration: 500 },
      { event: gained, duration: 500 },
    ]);
    useGameStore.setState((state) => ({
      gameState: { ...state.gameState!, stack: [buildStackEntry({ id: 90, source_id: X })] },
    }));
    const presentedLife = () => layer.present.mock.calls.map(([spec]) => spec).filter((spec) => spec.kind === "life");

    renderOverlay();

    // Neither the nominal slam deadline nor the step's duration can land it.
    act(() => {
      vi.advanceTimersByTime(650);
    });
    expect(presentedLife()).toEqual([]);
    expect(impact).toBeTypeOf("function");
    act(() => impact!());
    expect(presentedLife()).toEqual([{ kind: "life", playerId: 1, amount: 3, pace: 1 }]);
  });

  it("V13-5: the Classic style keeps the heal particles", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    seedLife([{ event: gained, duration: 500 }]);

    renderOverlay();

    expect(layer.present).not.toHaveBeenCalled();
    expect(particles.healEffect).toHaveBeenCalledTimes(1);
  });
});

describe("AnimationOverlay quiet removals", () => {
  const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
  const veiled = () => useAnimationStore.getState().flightVeiledObjectIds.has(X);

  function mountSeat() {
    const { container } = render(<div data-player-hud="0" />);
    container.firstElementChild!.getBoundingClientRect = () => new DOMRect(200, 200, 100, 50);
  }

  it("advances when a quiet WebGL flight falls back to the 400 ms Classic box", () => {
    vi.useFakeTimers();
    layer.supported = true;
    layer.present.mockImplementation((_spec, classic) => classic());
    const before = elves.onBattlefield().build();
    const after = elves.params({ zone: "Graveyard" }).build();
    const steps = normalizeEvents(
      [{ type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Graveyard" } }],
      { quietRemovalPresentation: "webgl" },
    );
    expect(steps[0].duration).toBe(QUIET_REMOVAL_FLIGHT_MS);
    currentSnapshot.set(X, new DOMRect(40, 600, 63, 88));
    act(() => {
      useGameStore.setState({ gameState: stateWith(before) });
      useAnimationStore.getState().setAnimationNewState(stateWith(after));
      useAnimationStore.getState().enqueueSteps(steps, 1);
    });
    mountSeat();
    renderOverlay();

    const box = vi.mocked(QuietRemovalAnimation).mock.lastCall?.[0].box;
    expect(box).toBeDefined();
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    act(() => { vi.advanceTimersByTime(QUIET_REMOVAL_BOX_MS); });
    act(() => box!.complete());
    act(() => { vi.advanceTimersByTime(1); });
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("keeps the step open until an exile's late Classic fallback box completes", () => {
    vi.useFakeTimers();
    layer.supported = true;
    let fallback: (() => void) | undefined;
    layer.present.mockImplementation((_spec, classic) => { fallback = classic; });
    // Final Judgment exiles Llanowar Elves: Battlefield->Exile is a quiet removal.
    const before = elves.onBattlefield().build();
    const after = elves.params({ zone: "Exile" }).build();
    const steps = normalizeEvents([exile], { quietRemovalPresentation: "webgl" });
    expect(steps[0].duration).toBe(QUIET_REMOVAL_BOX_MS);
    currentSnapshot.set(X, new DOMRect(40, 600, 63, 88));
    act(() => {
      useGameStore.setState({ gameState: stateWith(before) });
      useAnimationStore.getState().setAnimationNewState(stateWith(after));
      useAnimationStore.getState().enqueueSteps(steps, 1);
    });
    mountSeat();
    renderOverlay();
    expect(layer.present).toHaveBeenCalledTimes(1);
    expect(fallback).toBeTypeOf("function");

    // The layer waits on the face before falling back; no Classic box has started.
    act(() => { vi.advanceTimersByTime(120); });
    expect(vi.mocked(QuietRemovalAnimation).mock.calls).toHaveLength(0);
    // Keep the box deterministic: only box.complete() below ends it.
    vi.mocked(QuietRemovalAnimation).mockImplementationOnce(() => null);
    act(() => fallback!());
    const box = vi.mocked(QuietRemovalAnimation).mock.lastCall?.[0].box;
    expect(box).toBeDefined();

    // The step's own 400 ms duration passes while the Classic box is still playing.
    act(() => { vi.advanceTimersByTime(steps[0].duration - 120); });
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    act(() => box!.complete());
    act(() => { vi.advanceTimersByTime(1); });
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("releases a landed Classic veil when dispatch refuses that snapshot", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    useGameStore.setState({ lastCommittedSeq: 0 });
    seed(exile, elves.onBattlefield().build(), elves.params({ zone: "Exile" }).build());
    mountSeat();
    renderOverlay();

    const box = vi.mocked(QuietRemovalAnimation).mock.lastCall?.[0].box;
    expect(veiled()).toBe(true);
    act(() => box!.complete());
    expect(veiled()).toBe(true);
    expect(document.querySelector("[data-quiet-removal]")).toBeNull();

    act(() => discardPresentationTail(1));
    expect(veiled()).toBe(false);
  });

  it.each(["classic", "webgl"] as const)(
    "does not present a second %s removal when a redirect's report follows a visible effect",
    (style) => {
      vi.useFakeTimers();
      usePreferencesStore.setState({ cardAnimationStyle: style });
      layer.supported = true;
      const between = { type: "EffectResolved", data: { kind: "DealDamage", source_id: 9 } } as const;
      const destroyed = { type: "CreatureDestroyed", data: { object_id: X, source_id: 9 } } as const;
      const steps = normalizeEvents([exile, between, destroyed]);
      expect(steps.map((step) => step.effects.map(({ event }) => event.type))).toEqual([
        ["ZoneChanged"], ["EffectResolved"], ["CreatureDestroyed"],
      ]);
      currentSnapshot.set(X, new DOMRect(40, 100, 63, 88));
      useGameStore.setState({ gameState: stateWith(elves.onBattlefield().build()) });
      useAnimationStore.getState().setAnimationNewState(stateWith(elves.params({ zone: "Exile" }).build()));
      useAnimationStore.getState().enqueueSteps(steps, 1);
      mountSeat();
      renderOverlay();

      expect(document.querySelector("[data-quiet-removal]")).toBeNull();
      for (const step of steps.slice(0, -1)) {
        act(() => vi.advanceTimersByTime(step.duration));
      }
      if (style === "classic") expect(particles.explosion).toHaveBeenCalledTimes(1);
      else {
        expect(layer.present.mock.calls.map(([spec]) => spec)).toEqual([
          expect.objectContaining({ kind: "dissolve", objectId: X }),
          { kind: "covered", objectId: X },
        ]);
        expect(layer.present.mock.calls[0][0]).not.toHaveProperty("removal");
      }
    },
  );

  it("does not start a Classic box when a pending GL face falls back after reduced motion turns on", () => {
    layer.supported = true;
    seed(exile, elves.onBattlefield().build(), elves.params({ zone: "Exile" }).build());
    mountSeat();
    const { rerender } = renderOverlay();
    const fallback = layer.present.mock.calls[0][1];

    motion.reduced = true;
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(prefers-reduced-motion: reduce)",
      addEventListener() {},
      removeEventListener() {},
    }));
    rerender(<AnimationOverlay containerRef={containerRef} />);
    expect(overlayCanvas()).toBeNull();
    act(() => fallback());

    expect(document.querySelector("[data-quiet-removal]")).toBeNull();
    expect(veiled()).toBe(false);
  });

  it("cancels a Classic quiet removal at commit when its permanent returned to the battlefield", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const before = elves.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after = elves.onBattlefield().params({ incarnation: 6, display_visible_to_viewer: true }).build();
    seed(exile, before, after);
    mountSeat();
    const { container } = renderOverlay();
    expect(veiled()).toBe(true);
    expect(container.querySelector("[data-quiet-removal]")).not.toBeNull();

    act(() => useGameStore.setState((state) => ({ lastCommittedSeq: state.lastCommittedSeq + 1 })));
    expect(veiled()).toBe(false);
    expect(container.querySelector("[data-quiet-removal]")).toBeNull();
  });

  it("keeps a non-returning Classic quiet removal veiled at commit", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const before = elves.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after = elves.params({ zone: "Exile", display_visible_to_viewer: true }).build();
    seed(exile, before, after);
    mountSeat();
    const { container } = renderOverlay();
    expect(veiled()).toBe(true);
    expect(container.querySelector("[data-quiet-removal]")).not.toBeNull();

    act(() => useGameStore.setState((state) => ({ lastCommittedSeq: state.lastCommittedSeq + 1 })));
    expect(veiled()).toBe(true);
    expect(container.querySelector("[data-quiet-removal]")).not.toBeNull();
  });

  it("releases a Classic quiet removal when a later commit returns the permanent before the box completes", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const before = elves.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const exiled = elves.params({ zone: "Exile", display_visible_to_viewer: true }).build();
    const returned = elves.onBattlefield().params({ incarnation: 6, display_visible_to_viewer: true }).build();
    const returnedState = stateWith(returned);
    seed(exile, before, exiled);
    mountSeat();
    const { container } = renderOverlay();
    expect(veiled()).toBe(true);
    expect(container.querySelector("[data-quiet-removal]")).not.toBeNull();

    act(() => useGameStore.setState((state) => ({ lastCommittedSeq: state.lastCommittedSeq + 1 })));
    expect(veiled()).toBe(true);
    expect(container.querySelector("[data-quiet-removal]")).not.toBeNull();

    act(() => useGameStore.setState((state) => ({
      gameState: returnedState,
      lastCommittedSeq: state.lastCommittedSeq + 1,
    })));
    expect(veiled()).toBe(false);
    expect(container.querySelector("[data-quiet-removal]")).toBeNull();
  });
});

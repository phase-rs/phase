import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ManaCost, Player, PlayerId, TargetRef, WaitingFor } from "../../../adapter/types.ts";
import { dispatchAction, dispatchActionWithOutcome } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { SPECTATOR_PLAYER_ID } from "../../../constants/game.ts";
import type { GameMode } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildPendingCast,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  chooseXValueWaitingForFactory,
  declareAttackersWaitingForFactory,
  gameStateFactory,
  payAmountChoiceWaitingForFactory,
  playerFactory,
  priorityWaitingForFactory,
  targetSelectionWaitingForFactory,
  triggerTargetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import projectedDisenchant from "../../../test/fixtures/telepathy-disenchant-spectator-hand.json";
import { HandBadge } from "../HandBadge.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";
import { OpponentHand } from "../OpponentHand.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: (name: string) => ({ src: `${name}.png`, isLoading: false, isRotated: false, isFlip: false }),
}));

const layout = vi.hoisted(() => ({ mobile: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => false,
}));
vi.mock("../../../hooks/useIsMobile.ts", () => ({
  useIsMobile: () => layout.mobile,
  useIsCompactHeight: () => false,
}));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(),
}));

const HIDDEN = [401, 402];
const REVEALED = 403;

const hiddenHandCard = (id: number, owner = 0) => gameObjectFactory.withId(id).inHand().named("Hidden Card").build({
  owner, controller: owner, card_id: 0, face_down: true, display_visible_to_viewer: false, entered_battlefield_turn: null,
});
const hiddenLibraryCard = (id: number, owner = 0) => gameObjectFactory.withId(id).inLibrary().named("Hidden Card").build({
  owner, controller: owner, card_id: 0, face_down: true, display_visible_to_viewer: false, entered_battlefield_turn: null,
});
const bears = (
  id: number,
  owner = 0,
  { zone = "Hand", entered = null }: { zone?: "Hand" | "Battlefield"; entered?: number | null } = {},
) => gameObjectFactory.withId(id).named("Grizzly Bears").creature(2, 2).colored("Green").ownedBy(owner)
  .params({ zone, entered_battlefield_turn: entered })
  .build({
    card_id: REVEALED, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    display_visible_to_viewer: true,
  });

/** Seat 0 holds two private cards and one public one, seat 1 a private one. */
function setHands(gameMode: GameMode) {
  const watching = gameMode === "spectate";
  const privateCards = HIDDEN.map((id) => watching ? hiddenHandCard(id) : bears(id));
  setGameStoreForTest({
    gameMode,
    gameState: gameStateFactory
      .withPlayers(
        playerFactory.withId(0).build({ hand: [...HIDDEN, REVEALED], library: [404] }),
        playerFactory.withId(1).build({ hand: [501], library: [502] }),
      )
      .withObjects(...privateCards, bears(REVEALED), hiddenHandCard(501, 1), hiddenLibraryCard(404), hiddenLibraryCard(502, 1))
      .build({ public_revealed_cards: [REVEALED] }),
    legalActionsByObject: {},
  });
  useMultiplayerStore.setState({ isSpectator: watching, activePlayerId: watching ? SPECTATOR_PLAYER_ID : 0 });
}

type HandProjection = Pick<GameState, "objects" | "battlefield" | "stack" | "waiting_for" | "priority_player" | "next_object_id"> & {
  players: Pick<Player, "id" | "hand" | "graveyard">[];
};

function handProjection(snapshot: HandProjection) {
  // Turn 3: seat 1 cast Telepathy on turn 2, and seat 0 has just tapped two Plains for Disenchant.
  const lands = [
    { name: "Plains", owner: 0, entered: 1 },
    { name: "Plains", owner: 0, entered: 3 },
    { name: "Island", owner: 1, entered: 2 },
  ].map(({ name, owner, entered }, index) => gameObjectFactory.withId(610 + index).land().named(name).ownedBy(owner)
    .tapped().build({
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
      entered_battlefield_turn: entered,
    }));
  const telepathy = snapshot.objects["2"];
  return gameStateFactory.build({
    ...snapshot,
    turn_number: 3,
    active_player: 0,
    next_object_id: 613,
    objects: {
      ...snapshot.objects,
      ...(telepathy ? { "2": { ...telepathy, entered_battlefield_turn: 2 } } : {}),
      ...Object.fromEntries(lands.map((land) => [String(land.id), land])),
    },
    battlefield: [...snapshot.battlefield, ...lands.map((land) => land.id)],
    players: snapshot.players.map((player) => playerFactory.build(player)),
  });
}

const drawerPromptTypes = [
  "TargetSelection", "TriggerTargetSelection", "EquipTarget", "DeclareAttackers", "DeclareBlockers",
  "ChooseXValue", "PayAmountChoice",
] as const;

function drawerPrompt(type: typeof drawerPromptTypes[number], player = 1): {
  waitingFor: WaitingFor; permanents: GameObject[]; currentTriggerEvent?: GameEvent; life?: number;
} {
  const other = 1 - player;
  const source = (id: number) => gameObjectFactory.withId(id).ownedBy(player);
  const xCost = { type: "Cost", generic: 0, shards: ["X"] } satisfies ManaCost;
  const pendingFor = (id: number) => buildPendingCast({ object_id: id, card_id: id, activation_ability_index: 0 });
  const targetFields = (legalTargets: TargetRef[]) => ({
    target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
    selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
  });
  switch (type) {
    case "TargetSelection": {
      const pyromancer = source(601).creature(1, 1).named("Prodigal Pyromancer").withCost(["Red"], 2).colored("Red").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
        entered_battlefield_turn: 6,
      });
      return {
        waitingFor: targetSelectionWaitingForFactory.forPlayer(player).withData({
          pending_cast: pendingFor(pyromancer.id),
          ...targetFields([{ Player: other }, { Player: player }, { Object: pyromancer.id }]),
        }).build(),
        permanents: [pyromancer],
      };
    }
    case "TriggerTargetSelection": {
      const chupacabra = source(602).creature(2, 2).named("Ravenous Chupacabra").withCost(["Black", "Black"], 2).colored("Black").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Beast", "Horror"] },
        entered_battlefield_turn: 10,
      });
      const targets = [603, 604].map((id, index) =>
        bears(id, other, { zone: "Battlefield", entered: index === 0 ? 3 : 5 }));
      return {
        waitingFor: triggerTargetSelectionWaitingForFactory.forPlayer(player).withData({
          trigger_controller: player, source_id: chupacabra.id,
          description: "When this creature enters, destroy target creature an opponent controls.",
          ...targetFields(targets.map((target) => ({ Object: target.id }))),
        }).build(),
        permanents: [chupacabra, ...targets],
      };
    }
    case "EquipTarget": {
      const bonesplitter = source(605).artifact().named("Bonesplitter").withCost(["White"], 1).colored("White").build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
        entered_battlefield_turn: 2,
      });
      const bearer = bears(606, player, { zone: "Battlefield", entered: 3 });
      return {
        waitingFor: {
          type: "EquipTarget",
          data: { player, equipment_id: bonesplitter.id, valid_targets: [bearer.id] },
        } satisfies WaitingFor,
        permanents: [bonesplitter, bearer],
      };
    }
    case "DeclareAttackers": {
      const attacker = bears(607, player, { zone: "Battlefield", entered: 6 });
      return {
        waitingFor: declareAttackersWaitingForFactory.forPlayer(player).withData({
          valid_attacker_ids: [attacker.id],
          valid_attack_targets: [{ type: "Player", data: other }],
        }).build(),
        permanents: [attacker],
      };
    }
    case "DeclareBlockers": {
      const blocker = bears(608, player, { zone: "Battlefield", entered: 6 });
      const attacker = bears(609, other, { zone: "Battlefield", entered: 10 });
      return {
        waitingFor: {
          type: "DeclareBlockers",
          data: { player, valid_blocker_ids: [blocker.id], valid_block_targets: { [String(blocker.id)]: [attacker.id] } },
        } satisfies WaitingFor,
        permanents: [blocker, attacker],
      };
    }
    case "ChooseXValue": {
      const candelabra = source(610).named("Candelabra of Tawnos").withCost([], 1).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
        entered_battlefield_turn: 2,
      });
      return {
        waitingFor: chooseXValueWaitingForFactory.forPlayer(player).withData({
          min: 0, max: 0, pending_cast: { ...pendingFor(candelabra.id), cost: xCost, activation_residual: "XMana" },
        }).build(),
        permanents: [candelabra],
      };
    }
    case "PayAmountChoice": {
      const well = source(611).named("Well of Lost Dreams").withCost([], 4).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
        entered_battlefield_turn: 8,
      });
      return {
        waitingFor: payAmountChoiceWaitingForFactory.forPlayer(player).withData({
          resource: { type: "ManaGeneric", data: { base_cost: xCost } }, min: 0, max: 3, source_id: well.id,
        }).build(),
        permanents: [well],
        life: 23,
        currentTriggerEvent: { type: "LifeChanged", data: { player_id: player, amount: 3 } },
      };
    }
  }
}

type PromptDelivery = {
  activePlayer: PlayerId; lifePlayer?: PlayerId; currentTriggerEvent?: GameEvent; life?: number;
  authorizedSubmitter?: PlayerId; turnDecisionController?: PlayerId;
};

function deliverPromptState(waitingFor: WaitingFor, permanents: GameObject[], {
  activePlayer, lifePlayer, currentTriggerEvent, life, authorizedSubmitter, turnDecisionController,
}: PromptDelivery) {
  const extras = currentTriggerEvent ? { current_trigger_event: currentTriggerEvent } : {};
  const playerExtras = life === undefined ? {} : { life, life_gained_this_turn: 3 };
  act(() => useGameStore.setState((s) => ({
    waitingFor,
    gameState: s.gameState && ({
      ...s.gameState,
      ...extras,
      ...(turnDecisionController === undefined ? {} : { turn_decision_controller: turnDecisionController }),
      ...(authorizedSubmitter === undefined ? {} : {
        derived: { ...s.gameState.derived, unique_authorized_submitter: authorizedSubmitter },
      }),
      waiting_for: waitingFor,
      active_player: activePlayer,
      priority_player: activePlayer,
      turn_number: 10,
      players: s.gameState.players.map((p) =>
        p.id === lifePlayer && life !== undefined ? ({ ...p, ...playerExtras } as Player) : p),
      battlefield: [...new Set([...s.gameState.battlefield, ...permanents.map((card) => card.id)])],
      objects: {
        ...s.gameState.objects,
        ...Object.fromEntries(permanents.map((card) => [card.id, { ...card, display_visible_to_viewer: true }])),
      },
      next_object_id: 615,
    } as GameState),
  })));
}

function deliverPrompt(type: typeof drawerPromptTypes[number], player = 1) {
  const { waitingFor, permanents, currentTriggerEvent, life } = drawerPrompt(type, player);
  deliverPromptState(waitingFor, permanents, {
    activePlayer: type === "DeclareBlockers" ? 1 - player : player,
    lifePlayer: player,
    currentTriggerEvent,
    life,
  });
}

const handCard = (id: number) => document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
const drawerCard = (id: number) => document.querySelector<HTMLElement>(`[data-drawer-card="${id}"]`)!;

function openDrawer(gameMode: GameMode) {
  setHands(gameMode);
  const view = render(<><HandBadge /><MobileHandDrawer /></>);
  fireEvent.click(screen.getByRole("button", { name: /View full hand/ }));
  return view;
}

beforeEach(() => {
  layout.mobile = false;
  vi.clearAllMocks();
  useUiStore.setState(useUiStore.getInitialState());
  usePreferencesStore.setState({ handSort: "none", animationSpeedMultiplier: 1 });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  useMultiplayerStore.setState(useMultiplayerStore.getInitialState());
});

describe("the hand of a player who is being watched", () => {
  it.each([false, true])("shows the other hands' card back for each hidden card, slim bar %s", (slimBar) => {
    setHands("spectate");
    render(<><OpponentHand playerId={1} /><PlayerHand slimBar={slimBar} /></>);

    const theirs = document.querySelector("[data-opponent-hand-card] img")!;
    expect(document.querySelectorAll("[data-hand-card]")).toHaveLength(3);
    for (const id of HIDDEN) {
      const back = handCard(id).querySelector("img")!;
      expect(back.getAttribute("src")).toBe(theirs.getAttribute("src"));
      expect(back.alt).toBe(theirs.getAttribute("alt"));
      // The phone's hold looks for this mark.
      expect(handCard(id).dataset.cardBack).toBe("true");
    }
    expect(document.body.innerHTML).not.toContain("Hidden Card");
    // A revealed card still shows its face.
    expect(handCard(REVEALED).innerHTML).toContain("Grizzly Bears");
  });

  it("opens no preview for a hidden card, and still one for a revealed card", () => {
    setHands("spectate");
    render(<PlayerHand />);
    // Neither the card nor the face inside it, which index.css gives the pointer back through this variable.
    expect(handCard(HIDDEN[0]).style.pointerEvents).toBe("none");
    expect(handCard(HIDDEN[0]).style.getPropertyValue("--tap-through-events")).toBe("none");
    expect(handCard(REVEALED).style.pointerEvents).toBe("");
    expect(handCard(REVEALED).style.getPropertyValue("--tap-through-events")).toBe("");
    act(() => { fireEvent.mouseEnter(handCard(REVEALED)); });
    expect(useUiStore.getState().inspectedObjectId).toBe(REVEALED);
  });

  it.each([
    { phase: "preview", replacesPrompt: false },
    { phase: "drag", replacesPrompt: false },
    { phase: "return", replacesPrompt: false },
    { phase: "preview", replacesPrompt: true },
    { phase: "drag", replacesPrompt: true },
  ] as const)("drops a card held on the phone once it is hidden during $phase (prompt replaced: $replacesPrompt)", ({ phase, replacesPrompt }) => {
    layout.mobile = true;
    vi.useFakeTimers();
    // Unseated snapshots just before and after Disenchant destroys seat 1's Telepathy.
    const { cardId, before, after } = projectedDisenchant as unknown as {
      cardId: number;
      before: HandProjection;
      after: HandProjection;
    };
    setGameStoreForTest({
      gameMode: "spectate",
      gameState: handProjection(before),
      legalActionsByObject: {},
    });
    useMultiplayerStore.setState({ isSpectator: true, activePlayerId: SPECTATOR_PLAYER_ID });
    render(<PlayerHand />);

    const card = handCard(cardId);
    const hand = card.closest<HTMLElement>("[data-player-hand]")!;
    const handCount = hand.querySelectorAll("[data-hand-card]").length;
    expect(card.querySelector("img")).toHaveAttribute("src", "Grizzly Bears.png");
    const bounds = new DOMRect(0, 40, 100, 140);
    card.getBoundingClientRect = () => bounds;
    hand.getBoundingClientRect = () => bounds;
    const touch = { button: 0, clientX: 50, isPrimary: true, pointerId: 8, pointerType: "touch" };
    fireEvent.pointerDown(card, { ...touch, clientY: 100 });
    act(() => vi.advanceTimersByTime(400));
    expect(useUiStore.getState().mobileHandGesture).toMatchObject({ objectId: cardId, phase: "preview" });
    expect(useUiStore.getState().cardGestureHoldOwners.size).toBe(1);
    if (phase !== "preview") {
      fireEvent.pointerMove(hand, { ...touch, clientY: 10 });
      expect(card).toHaveAttribute("data-hand-held-source");
      expect(document.querySelector("[data-held-hand-card]")).not.toBeNull();
    }
    if (phase === "return") {
      fireEvent.pointerUp(hand, { ...touch, clientY: 10 });
      expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(1);
      expect(useUiStore.getState().mobileHandGesture?.completeReturn).toBeTypeOf("function");
    }
    expect(useUiStore.getState().mobileHandGesture?.phase).toBe(phase);

    // Sample the DOM when the layout effect retires the hold, before a new render can fix the slot.
    const slotAtRelease = vi.fn();
    const unsubscribe = useUiStore.subscribe((next, previous) => {
      if (previous.mobileHandGesture && !next.mobileHandGesture) {
        slotAtRelease({
          held: card.hasAttribute("data-hand-held-source"),
          collapsed: card.classList.contains("w-0") || card.classList.contains("opacity-0"),
          ariaHidden: card.hasAttribute("aria-hidden"),
        });
      }
    });
    try {
      // Keep the same priority prompt for the live hold cases to exercise visibility teardown.
      // The real delivery replaces it in the same update; the refused return also replaces it.
      act(() => useGameStore.setState({
        gameState: handProjection(after),
        ...(phase === "return" || replacesPrompt ? { waitingFor: after.waiting_for } : {}),
      }));
    } finally {
      unsubscribe();
    }

    expect(handCard(cardId)).toBe(card);
    expect(hand.querySelectorAll("[data-hand-card]")).toHaveLength(handCount);
    expect(card.querySelector("img")).toHaveAttribute("src", "card-back.png");
    if (!replacesPrompt) {
      expect(slotAtRelease).toHaveBeenCalledExactlyOnceWith({ held: false, collapsed: false, ariaHidden: false });
    }

    const expectReleased = () => {
      expect(hand.querySelectorAll(`[data-hand-card][data-object-id="${cardId}"]`)).toHaveLength(1);
      expect(card.querySelectorAll('img[src="card-back.png"]')).toHaveLength(1);
      expect(document.querySelector("[data-held-hand-card]")).toBeNull();
      expect(useUiStore.getState()).toMatchObject({
        mobileHandGesture: null,
        inspectedObjectId: null,
        touchHoldObjectId: null,
        cardReturnPreviewOwners: new Set(),
        cardGestureHoldOwners: new Set(),
      });
    };
    expectReleased();
    if (phase !== "return") {
      fireEvent.pointerMove(hand, { ...touch, clientY: 0 });
      expectReleased();
      fireEvent.pointerUp(hand, { ...touch, clientY: 0 });
      expectReleased();
    }
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(dispatchActionWithOutcome).not.toHaveBeenCalled();
  });

  it("shows the backs in the phone drawer too, with nothing to press or move", () => {
    setHands("spectate");
    act(() => useUiStore.getState().setMobileHandOpen(true));
    render(<MobileHandDrawer />);

    for (const id of HIDDEN) {
      expect(drawerCard(id).querySelector("img")?.getAttribute("src")).toBe("card-back.png");
      expect(drawerCard(id).tagName).toBe("DIV");
    }
    expect(document.body.innerHTML).not.toContain("Hidden Card");
    expect(screen.queryByRole("button", { name: /^Move / })).toBeNull();
  });

  it("keeps every card in its player's order, whatever the watcher's own hand is sorted and filtered by", () => {
    usePreferencesStore.setState({ handSort: "name" });
    act(() => useUiStore.setState({ handFilter: "lands", mobileHandOpen: true }));
    const ids = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)].map((card) => Number(card.dataset.objectId));

    setHands("spectate");
    const watched = render(<><PlayerHand /><MobileHandDrawer /></>);
    expect(ids("[data-hand-card]")).toEqual([...HIDDEN, REVEALED]);
    expect(ids("[data-drawer-card]")).toEqual([...HIDDEN, REVEALED]);
    expect(document.querySelector("[data-hand-organizer]")).toBeNull();
    expect(document.querySelector("select")).toBeNull();
    watched.unmount();

    // A seated player's own filter still works: no card here is a land.
    setHands("online");
    render(<><PlayerHand /><MobileHandDrawer /></>);
    expect(ids("[data-hand-card]")).toEqual([]);
    expect(ids("[data-drawer-card]")).toEqual([]);
    expect(document.querySelector("[data-hand-organizer]")).not.toBeNull();
    expect(document.querySelector("select")).not.toBeNull();
  });

  it.each(drawerPromptTypes)("keeps the drawer open for %s when this viewer cannot answer it", (type) => {
    for (const [mode, player] of [["spectate", 1], ["spectate", 0], ["online", 1], ["local", 1]] as const) {
      const view = openDrawer(mode);
      deliverPrompt(type, player);
      expect(useUiStore.getState().mobileHandOpen).toBe(true);
      expect(drawerCard(REVEALED)).toBeInTheDocument();
      view.unmount();
    }
  });

  it.each(drawerPromptTypes)("closes the open drawer for %s when this viewer answers it", (type) => {
    for (const mode of ["online", "local"] as const) {
      const view = openDrawer(mode);
      deliverPrompt(type, 0);
      expect(useUiStore.getState().mobileHandOpen).toBe(false);
      view.unmount();
    }
  });

  it("closes a reopened drawer when the next prompt is a different kind", () => {
    const view = openDrawer("online");
    deliverPrompt("TargetSelection", 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    act(() => useUiStore.getState().setMobileHandOpen(true));
    deliverPrompt("ChooseXValue", 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    view.unmount();
  });

  it("leaves a reopened drawer open when the next prompt is the same kind and this viewer stays authorized", () => {
    const view = openDrawer("online");
    deliverPrompt("TargetSelection", 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    act(() => useUiStore.getState().setMobileHandOpen(true));
    deliverPrompt("TargetSelection", 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
    view.unmount();
  });

  it("closes when a second prompt of the same kind newly authorizes this viewer", () => {
    const attacker1 = bears(601, 0, { zone: "Battlefield", entered: 6 });
    const attacker2 = bears(602, 0, { zone: "Battlefield", entered: 6 });
    const blocker1 = bears(603, 1, { zone: "Battlefield", entered: 6 });
    const blocker2 = bears(604, 2, { zone: "Battlefield", entered: 6 });
    setGameStoreForTest({
      gameMode: "online",
      gameState: gameStateFactory
        .withPlayers(0, 1, playerFactory.withId(2).build({ hand: [605] }))
        .withObjects(attacker1, attacker2, blocker1, blocker2, bears(605, 2))
        .activePlayer(0)
        .build(),
      legalActionsByObject: {},
    });
    useMultiplayerStore.setState({ isSpectator: false, activePlayerId: 2 });
    const view = render(<><HandBadge /><MobileHandDrawer /></>);
    fireEvent.click(screen.getByRole("button", { name: /View full hand/ }));
    const blockers = (player: PlayerId, blocker: GameObject, attacker: GameObject): WaitingFor => ({
      type: "DeclareBlockers",
      data: { player, valid_blocker_ids: [blocker.id], valid_block_targets: { [String(blocker.id)]: [attacker.id] } },
    });
    const permanents = [attacker1, attacker2, blocker1, blocker2];
    deliverPromptState(blockers(1, blocker1, attacker1), permanents, { activePlayer: 0 });
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
    deliverPromptState(blockers(2, blocker2, attacker2), permanents, { activePlayer: 0 });
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    view.unmount();
  });

  it("switches perspective on a controlled turn and closes only the controller's drawer", () => {
    for (const viewer of [0, 1] as const) {
      setHands("online");
      useMultiplayerStore.setState({ activePlayerId: viewer });
      const priority = priorityWaitingForFactory.forPlayer(1).build();
      act(() => useGameStore.setState((s) => ({
        waitingFor: priority,
        gameState: s.gameState && ({
          ...s.gameState, active_player: 1, priority_player: 1, waiting_for: priority, turn_decision_controller: 0,
        } as GameState),
      })));
      const view = render(<><HandBadge /><MobileHandDrawer /></>);
      fireEvent.click(screen.getByRole("button", { name: /View full hand/ }));
      expect(drawerCard(501)).toBeInTheDocument();
      expect(drawerCard(REVEALED)).not.toBeInTheDocument();
      const { waitingFor, permanents } = drawerPrompt("DeclareAttackers", 1);
      deliverPromptState(waitingFor, permanents, {
        activePlayer: 1, turnDecisionController: 0, authorizedSubmitter: 0,
      });
      expect(useUiStore.getState().mobileHandOpen).toBe(viewer === 1);
      view.unmount();
    }
  });

  it("shows a seated player their own cards and reorder controls", () => {
    setHands("online");
    act(() => useUiStore.getState().setMobileHandOpen(true));
    render(<><PlayerHand /><MobileHandDrawer /></>);

    for (const id of HIDDEN) {
      expect(handCard(id).querySelector("img")?.getAttribute("src")).toBe("Grizzly Bears.png");
      expect(handCard(id).style.pointerEvents).toBe("");
      expect(handCard(id).style.getPropertyValue("--tap-through-events")).toBe("");
      expect(drawerCard(id).tagName).toBe("BUTTON");
    }
    expect(screen.getAllByRole("button", { name: /^Move / }).length).toBeGreaterThan(0);
  });
});

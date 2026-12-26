import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, ManaCost, Player, TargetRef } from "../../../adapter/types.ts";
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
  gameStateFactory,
  payAmountChoiceWaitingForFactory,
  playerFactory,
  targetSelectionWaitingForFactory,
  triggerTargetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import projectedDisenchant from "../../../test/fixtures/telepathy-disenchant-spectator-hand.json";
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
const bears = (id: number) => gameObjectFactory.withId(id).inHand().named("Grizzly Bears").creature(2, 2).colored("Green").build({
  card_id: REVEALED, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
  mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
  display_visible_to_viewer: true, entered_battlefield_turn: null,
});

/** Seat 0 holds two private cards and one public one, seat 1 a private one. */
function setHands(gameMode: GameMode) {
  const watching = gameMode === "spectate";
  const privateCards = HIDDEN.map((id) => watching ? hiddenHandCard(id) : bears(id));
  setGameStoreForTest({
    gameMode,
    gameState: gameStateFactory
      .withPlayers(playerFactory.withId(0).build({ hand: [...HIDDEN, REVEALED] }), playerFactory.withId(1).build({ hand: [501] }))
      .withObjects(...privateCards, bears(REVEALED), hiddenHandCard(501, 1))
      .build({ public_revealed_cards: [REVEALED] }),
    legalActionsByObject: {},
  });
  useMultiplayerStore.setState({ isSpectator: watching, activePlayerId: watching ? SPECTATOR_PLAYER_ID : 0 });
}

type HandProjection = Pick<GameState, "objects" | "battlefield" | "stack" | "waiting_for" | "priority_player" | "next_object_id"> & {
  players: Pick<Player, "id" | "hand" | "graveyard">[];
};

function handProjection(snapshot: HandProjection) {
  return gameStateFactory.build({ ...snapshot, players: snapshot.players.map((player) => playerFactory.build(player)) });
}

const drawerPromptTypes = ["TargetSelection", "TriggerTargetSelection", "ChooseXValue", "PayAmountChoice"] as const;

function drawerPrompt(type: typeof drawerPromptTypes[number]) {
  const source = gameObjectFactory.withId(601).ownedBy(1);
  const xCost = { type: "Cost", generic: 0, shards: ["X"] } satisfies ManaCost;
  const pending = buildPendingCast({ object_id: 601, card_id: 601, activation_ability_index: 0 });
  const targetFields = (legalTargets: TargetRef[]) => ({
    target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
    selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
  });
  switch (type) {
    case "TargetSelection": {
      const pyromancer = source.creature(1, 1).named("Prodigal Pyromancer").withCost(["Red"], 2).colored("Red").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
      });
      return {
        waitingFor: targetSelectionWaitingForFactory.forPlayer(1).withData({
          pending_cast: pending, ...targetFields([{ Player: 0 }, { Player: 1 }, { Object: pyromancer.id }]),
        }).build(),
        permanents: [pyromancer],
      };
    }
    case "TriggerTargetSelection": {
      const chupacabra = source.creature(2, 2).named("Ravenous Chupacabra").withCost(["Black", "Black"], 2).colored("Black").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Beast", "Horror"] },
      });
      const target = { ...bears(602), zone: "Battlefield" as const, entered_battlefield_turn: 1 };
      return {
        waitingFor: triggerTargetSelectionWaitingForFactory.forPlayer(1).withData({
          trigger_controller: 1, source_id: chupacabra.id,
          description: "When this creature enters, destroy target creature an opponent controls.",
          ...targetFields([{ Object: target.id }]),
        }).build(),
        permanents: [chupacabra, target],
      };
    }
    case "ChooseXValue": {
      const magus = source.creature(1, 2).named("Magus of the Candelabra").withCost(["Green"]).colored("Green").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
      });
      // Both viewers are outside the choosing seat, so the X range collapses to its minimum.
      return {
        waitingFor: chooseXValueWaitingForFactory.forPlayer(1).withData({
          min: 0, max: 0, pending_cast: { ...pending, cost: xCost, activation_residual: "XMana" },
        }).build(),
        permanents: [magus],
      };
    }
    case "PayAmountChoice": {
      const well = source.named("Well of Lost Dreams").withCost([], 4).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
      });
      return {
        waitingFor: payAmountChoiceWaitingForFactory.forPlayer(1).withData({
          resource: { type: "ManaGeneric", data: { base_cost: xCost } }, min: 0, max: 3, source_id: well.id,
        }).build(),
        permanents: [well],
      };
    }
  }
}

const handCard = (id: number) => document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
const drawerCard = (id: number) => document.querySelector<HTMLElement>(`[data-drawer-card="${id}"]`)!;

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

  it.each(["preview", "drag", "return"] as const)("drops a card held on the phone once it is hidden during %s", (phase) => {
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
      // The refused return has no pointer and survives the normal prompt replacement on its own.
      act(() => useGameStore.setState({
        gameState: handProjection(after),
        ...(phase === "return" ? { waitingFor: after.waiting_for } : {}),
      }));
    } finally {
      unsubscribe();
    }

    expect(handCard(cardId)).toBe(card);
    expect(hand.querySelectorAll("[data-hand-card]")).toHaveLength(handCount);
    expect(card.querySelector("img")).toHaveAttribute("src", "card-back.png");
    expect(slotAtRelease).toHaveBeenCalledExactlyOnceWith({ held: false, collapsed: false, ariaHidden: false });

    const expectReleased = () => {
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

  it.each(drawerPromptTypes)("keeps the watcher's drawer open for %s and closes the seated player's", (type) => {
    const { waitingFor, permanents } = drawerPrompt(type);
    for (const mode of ["spectate", "online"] as const) {
      setHands(mode);
      useUiStore.getState().setMobileHandOpen(true);
      const view = render(<MobileHandDrawer />);
      expect(drawerCard(REVEALED)).toBeInTheDocument();

      act(() => useGameStore.setState((s) => ({
        waitingFor,
        gameState: s.gameState && {
          ...s.gameState,
          waiting_for: waitingFor,
          active_player: 1,
          priority_player: 1,
          battlefield: permanents.map((card) => card.id),
          objects: {
            ...s.gameState.objects,
            ...Object.fromEntries(permanents.map((card) => [card.id, { ...card, display_visible_to_viewer: true }])),
          },
          next_object_id: 603,
        },
      })));

      expect(useUiStore.getState().mobileHandOpen).toBe(mode === "spectate");
      if (mode === "spectate") expect(drawerCard(REVEALED)).toBeInTheDocument();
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

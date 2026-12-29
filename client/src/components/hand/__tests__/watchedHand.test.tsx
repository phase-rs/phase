import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ManaCost, Player, TargetRef } from "../../../adapter/types.ts";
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
  buildStackEntry,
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
const hiddenLibraryCard = (id: number, owner = 0) => gameObjectFactory.withId(id).inLibrary().named("Hidden Card").build({
  owner, controller: owner, card_id: 0, face_down: true, display_visible_to_viewer: false, entered_battlefield_turn: null,
});
const bears = (id: number) => gameObjectFactory.withId(id).inHand().named("Grizzly Bears").creature(2, 2).colored("Green").build({
  card_id: REVEALED, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
  mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
  display_visible_to_viewer: true, entered_battlefield_turn: null,
});

/** Seat 0 holds two private cards and one public one, seat 1 a private one. Each seat sees its own. */
function setHands(gameMode: GameMode, seat: 0 | 1 = 0) {
  const watching = gameMode === "spectate";
  const privateCards = HIDDEN.map((id) => watching || seat !== 0 ? hiddenHandCard(id) : bears(id));
  const seat1Card = watching || seat !== 1 ? hiddenHandCard(501, 1) : { ...bears(501), owner: 1, controller: 1 };
  setGameStoreForTest({
    gameMode,
    gameState: gameStateFactory
      .withPlayers(
        playerFactory.withId(0).build({ hand: [...HIDDEN, REVEALED], library: [404] }),
        playerFactory.withId(1).build({ hand: [501], library: [502] }),
      )
      .withObjects(...privateCards, bears(REVEALED), seat1Card, hiddenLibraryCard(404), hiddenLibraryCard(502, 1))
      .build({ public_revealed_cards: [REVEALED] }),
    legalActionsByObject: {},
  });
  useMultiplayerStore.setState({ isSpectator: watching, activePlayerId: watching ? SPECTATOR_PLAYER_ID : seat });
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
  "TargetSelection", "TriggerTargetSelection", "ChooseXValue", "PayAmountChoice",
] as const;

type DrawerPrompt = Pick<GameState, "waiting_for"> &
  Partial<Pick<GameState, "stack" | "resolving_stack_entry" | "pending_cast">> & { permanents: GameObject[] };

function drawerPrompt(type: typeof drawerPromptTypes[number], canViewPrivate: boolean): DrawerPrompt {
  const source = gameObjectFactory.withId(601).ownedBy(1);
  const xCost = { type: "Cost", generic: 0, shards: ["X"] } satisfies ManaCost;
  const tap = { type: "Tap" };
  const activation = { object_id: 601, card_id: 0, activation_ability_index: 0, activation_cost: tap };
  const targetFields = (legalTargets: TargetRef[]) => ({
    target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
    selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
  });
  const lands = (count: number, tapped = false) => Array.from({ length: count }, (_, index) => {
    const name = index < 2 ? "Swamp" : "Mountain";
    return gameObjectFactory.withId(610 + index).land().named(name).ownedBy(1).build({
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
      entered_battlefield_turn: 2 * (index + 1), tapped,
    });
  });
  const triggerEntry = (card: GameObject, description?: string) => buildStackEntry({
    id: 615, source_id: card.id, controller: 1,
    kind: { type: "TriggeredAbility", data: {
      source_id: card.id, source_name: card.name, ...(description && { description }),
      ability: { targets: [], source_card_id: card.card_id },
    } },
  });
  switch (type) {
    case "TargetSelection": {
      const pyromancer = source.creature(1, 1).named("Prodigal Pyromancer").withCost(["Red"], 2).colored("Red")
        .build({ entered_battlefield_turn: 6 });
      return {
        waiting_for: targetSelectionWaitingForFactory.forPlayer(1).withData({
          pending_cast: buildPendingCast({
            ...activation,
            activation_cost_snapshot: { base_cost: tap, lock: { type: "Locked", data: { point: "Announcement" } } },
          }),
          ...targetFields([{ Player: 0 }, { Player: 1 }, { Object: pyromancer.id }]),
        }).build(),
        permanents: [pyromancer],
      };
    }
    case "TriggerTargetSelection": {
      const chupacabra = source.creature(2, 2).named("Ravenous Chupacabra").withCost(["Black", "Black"], 2).colored("Black")
        .build({ entered_battlefield_turn: 10 });
      const targets = [602, 603].map((id, index) => ({
        ...bears(id), zone: "Battlefield" as const, entered_battlefield_turn: index === 0 ? 3 : 5,
      }));
      const description = "When this creature enters, destroy target creature an opponent controls.";
      const event: GameEvent = { type: "ZoneChanged", data: { object_id: chupacabra.id, from: "Stack", to: "Battlefield" } };
      return {
        waiting_for: triggerTargetSelectionWaitingForFactory.forPlayer(1).withData({
          trigger_controller: 1, source_id: chupacabra.id, description,
          ...(canViewPrivate && { trigger_event: event, trigger_events: [event] }),
          ...targetFields(targets.map((target) => ({ Object: target.id }))),
        }).build(),
        permanents: [chupacabra, ...targets, ...lands(4, true)],
        stack: [triggerEntry(chupacabra, description)],
      };
    }
    case "ChooseXValue": {
      const pending = buildPendingCast({
        ...activation, cost: xCost, activation_residual: "XMana",
        activation_cost_snapshot: {
          base_cost: { type: "Composite", costs: [{ type: "Mana", cost: xCost }, tap] },
          lock: { type: "Open", data: { point: "XAnnounced" } },
        },
      });
      return {
        waiting_for: chooseXValueWaitingForFactory.forPlayer(1).withData({
          min: 0, max: canViewPrivate ? 5 : 0, pending_cast: pending,
          ...(canViewPrivate && { x_cost_previews: Array.from({ length: 6 }, (_, x): [number, ManaCost] =>
            [x, { type: "Cost", generic: x, shards: [] }]) }),
        }).build(),
        pending_cast: pending,
        permanents: [source.named("Candelabra of Tawnos").withCost([], 1).build({ entered_battlefield_turn: 2 }), ...lands(5)],
      };
    }
    case "PayAmountChoice": {
      const well = source.named("Well of Lost Dreams").withCost([], 4).build({ entered_battlefield_turn: 8 });
      return {
        waiting_for: payAmountChoiceWaitingForFactory.forPlayer(1).withData({
          resource: { type: "ManaGeneric", data: { base_cost: xCost, composition: "ConcretizeX" } },
          min: 0, max: 3, accumulated: 0, source_id: well.id,
        }).build(),
        permanents: [well, ...lands(5)],
        resolving_stack_entry: triggerEntry(well),
      };
    }
  }
}

function deliverPrompt(type: typeof drawerPromptTypes[number], viewer: "spectate" | 0 | 1, submitter: 0 | 1 = 1) {
  // CR 724.4 + CR 724.5: the controller sees the controlled player's hand and answers for them.
  const { permanents, ...prompt } = drawerPrompt(type, viewer === 1 || viewer === submitter);
  act(() => useGameStore.setState((s) => ({
    waitingFor: prompt.waiting_for,
    gameState: s.gameState && {
      ...s.gameState, ...prompt,
      has_pending_cast: type === "TargetSelection" || type === "ChooseXValue",
      ...(submitter === 0 && { turn_decision_controller: 0 }),
      derived: { ...s.gameState.derived, unique_authorized_submitter: submitter },
      active_player: 1, priority_player: submitter, turn_number: 10,
      battlefield: permanents.map((card) => card.id),
      objects: {
        ...s.gameState.objects,
        ...(viewer === 0 && submitter === 0 && { 501: { ...bears(501), owner: 1, controller: 1 } }),
        ...Object.fromEntries(permanents.map((card) => [card.id, { ...card, display_visible_to_viewer: true }])),
      },
      next_object_id: 616,
    },
  })));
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

  it.each(drawerPromptTypes)("keeps a watcher's or another seat's drawer open for %s and closes the answering seat's", (type) => {
    for (const viewer of ["spectate", 0, 1] as const) {
      if (viewer === "spectate") setHands("spectate");
      else setHands("online", viewer);
      useUiStore.getState().setMobileHandOpen(true);
      const view = render(<MobileHandDrawer />);
      expect(useUiStore.getState().mobileHandOpen).toBe(true);

      deliverPrompt(type, viewer);

      expect(useUiStore.getState().mobileHandOpen).toBe(viewer !== 1);
      if (viewer !== 1) expect(drawerCard(REVEALED)).toBeInTheDocument();
      view.unmount();
    }
  });

  it("closes the controller's drawer but not the controlled player's drawer", () => {
    for (const viewer of [0, 1] as const) {
      setHands("online", viewer);
      useUiStore.getState().setMobileHandOpen(true);
      const view = render(<MobileHandDrawer />);

      deliverPrompt("TriggerTargetSelection", viewer, 0);
      expect(useUiStore.getState().mobileHandOpen).toBe(viewer === 1);
      view.unmount();
    }
  });

  it("closes the drawer when the same target prompt moves on to the player's own choice", () => {
    setHands("online");
    useUiStore.getState().setMobileHandOpen(true);
    render(<MobileHandDrawer />);

    // CR 601.2c: seat 1 casts Volcanic Offering; its second and fourth targets are "of an opponent's choice".
    const offering = gameObjectFactory.withId(601).ownedBy(1).named("Volcanic Offering").withCost(["Red"], 4).colored("Red")
      .build({ zone: "Stack", card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] } });
    const lands = [610, 611].map((id) => gameObjectFactory.withId(id).land().named("Wasteland").ownedBy(0).build({
      card_types: { supertypes: [], core_types: ["Land"], subtypes: [] },
    }));
    const creatures = [602, 603].map((id) => ({ ...bears(id), zone: "Battlefield" as const }));
    const landTargets = lands.map((card): TargetRef => ({ Object: card.id }));
    const creatureTargets = creatures.map((card): TargetRef => ({ Object: card.id }));
    const announce = (slot: 0 | 1, chooser: 0 | 1) => {
      const waitingFor = targetSelectionWaitingForFactory.forPlayer(chooser).withData({
        pending_cast: buildPendingCast({ object_id: offering.id, card_id: offering.card_id, cost: offering.mana_cost }),
        target_slots: [landTargets, landTargets, creatureTargets, creatureTargets].map((legal_targets, index) =>
          buildTargetSelectionSlot({ legal_targets, ...(index % 2 === 1 && { chooser: 0 }) })),
        selection: buildTargetSelectionProgress({
          current_slot: slot,
          selected_slots: landTargets.slice(0, slot),
          current_legal_targets: landTargets,
        }),
      }).build();
      act(() => useGameStore.setState((s) => ({
        waitingFor,
        gameState: s.gameState && {
          ...s.gameState,
          waiting_for: waitingFor,
          has_pending_cast: true,
          derived: { ...s.gameState.derived, unique_authorized_submitter: chooser },
          active_player: 1, priority_player: 1, turn_number: 10,
          battlefield: [...lands, ...creatures].map((card) => card.id),
          objects: {
            ...s.gameState.objects,
            ...Object.fromEntries([offering, ...lands, ...creatures].map((card) => [card.id, card])),
          },
          next_object_id: 616,
        },
      })));
    };

    announce(0, 1);
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
    announce(1, 0);
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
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

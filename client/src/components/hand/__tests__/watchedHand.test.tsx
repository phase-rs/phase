import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ManaCost, Player, TargetRef, WaitingFor } from "../../../adapter/types.ts";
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
const hiddenLibraryCard = (id: number, owner = 0) => gameObjectFactory.withId(id).inLibrary().named("Hidden Card").build({
  owner, controller: owner, card_id: 0, face_down: true, display_visible_to_viewer: false, entered_battlefield_turn: null,
});
const bears = (id: number) => gameObjectFactory.withId(id).inHand().named("Grizzly Bears").creature(2, 2).colored("Green").build({
  card_id: REVEALED, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
  mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
  display_visible_to_viewer: true, entered_battlefield_turn: null,
});
const battlefieldBears = (id: number, owner: number, enteredBattlefieldTurn: number, tapped = false) =>
  gameObjectFactory.withId(id).onBattlefield().named("Grizzly Bears").creature(2, 2).colored("Green").ownedBy(owner).build({
    card_id: REVEALED, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    display_visible_to_viewer: true, entered_battlefield_turn: enteredBattlefieldTurn, tapped,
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
  "TargetSelection", "TriggerTargetSelection", "ChooseXValue", "PayAmountChoice",
  "EquipTarget", "DeclareAttackers", "DeclareBlockers",
] as const;

type DrawerPrompt = {
  waitingFor: WaitingFor;
  permanents: GameObject[];
  currentTriggerEvent?: GameEvent;
  life?: number;
  stateOverrides?: Partial<GameState>;
};

function combatState(attackers: NonNullable<GameState["combat"]>["attackers"] = []): NonNullable<GameState["combat"]> {
  return {
    attackers,
    blocker_assignments: {},
    blocker_to_attacker: {},
    blockers_declared_by: [],
    pending_blocker_declaration_events: [],
    damage_assignments: {},
    first_strike_done: false,
    damage_step_index: null,
    pending_damage: [],
    regular_damage_done: false,
  };
}

function drawerPrompt(type: typeof drawerPromptTypes[number]): DrawerPrompt {
  const source = gameObjectFactory.withId(601).ownedBy(1);
  const xCost = { type: "Cost", generic: 0, shards: ["X"] } satisfies ManaCost;
  const pending = buildPendingCast({ object_id: 601, card_id: 601, activation_ability_index: 0 });
  const targetFields = (legalTargets: TargetRef[]) => ({
    target_slots: [buildTargetSelectionSlot({ legal_targets: legalTargets })],
    selection: buildTargetSelectionProgress({ current_legal_targets: legalTargets }),
  });
  // Seat 1 is on turn 10: its five lands entered on its turns 2, 4, 6, 8 and 10.
  const lands = ["Swamp", "Swamp", "Mountain", "Mountain", "Mountain"].map((name, index) =>
    gameObjectFactory.withId(610 + index).land().named(name).ownedBy(1).build({
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
      entered_battlefield_turn: [2, 4, 6, 8, 10][index],
      tapped: type === "TriggerTargetSelection" && index < 4,
    }));
  switch (type) {
    case "TargetSelection": {
      const pyromancer = source.creature(1, 1).named("Prodigal Pyromancer").withCost(["Red"], 2).colored("Red").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
        entered_battlefield_turn: 6,
      });
      return {
        waitingFor: targetSelectionWaitingForFactory.forPlayer(1).withData({
          pending_cast: pending, ...targetFields([{ Player: 0 }, { Player: 1 }, { Object: pyromancer.id }]),
        }).build(),
        permanents: [pyromancer, ...lands],
      };
    }
    case "TriggerTargetSelection": {
      const chupacabra = source.creature(2, 2).named("Ravenous Chupacabra").withCost(["Black", "Black"], 2).colored("Black").build({
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Beast", "Horror"] },
        entered_battlefield_turn: 10,
      });
      const targets = [602, 603].map((id, index) => ({
        ...bears(id), zone: "Battlefield" as const, entered_battlefield_turn: index === 0 ? 3 : 5,
      }));
      return {
        waitingFor: triggerTargetSelectionWaitingForFactory.forPlayer(1).withData({
          trigger_controller: 1, source_id: chupacabra.id,
          description: "When this creature enters, destroy target creature an opponent controls.",
          ...targetFields(targets.map((target) => ({ Object: target.id }))),
        }).build(),
        permanents: [chupacabra, ...targets, ...lands],
      };
    }
    case "ChooseXValue": {
      const candelabra = source.named("Candelabra of Tawnos").withCost([], 1).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
        entered_battlefield_turn: 2,
      });
      // Both viewers are outside the choosing seat, so the X range collapses to its minimum.
      return {
        waitingFor: chooseXValueWaitingForFactory.forPlayer(1).withData({
          min: 0, max: 0, pending_cast: { ...pending, cost: xCost, activation_residual: "XMana" },
        }).build(),
        permanents: [candelabra, ...lands],
      };
    }
    case "PayAmountChoice": {
      const well = source.named("Well of Lost Dreams").withCost([], 4).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
        entered_battlefield_turn: 8,
      });
      return {
        waitingFor: payAmountChoiceWaitingForFactory.forPlayer(1).withData({
          resource: { type: "ManaGeneric", data: { base_cost: xCost } }, min: 0, max: 3, source_id: well.id,
        }).build(),
        permanents: [well, ...lands],
        life: 23,
        currentTriggerEvent: { type: "LifeChanged", data: { player_id: 1, amount: 3 } },
      };
    }
    case "EquipTarget": {
      const bonesplitter = source.named("Bonesplitter").artifact().withCost([], 1).build({
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
        keywords: [{ Equip: { type: "Cost", generic: 1, shards: [] } }],
        base_keywords: [{ Equip: { type: "Cost", generic: 1, shards: [] } }],
        entered_battlefield_turn: 2,
      });
      const targets = [
        battlefieldBears(602, 1, 6),
        battlefieldBears(603, 1, 8),
      ];
      return {
        waitingFor: {
          type: "EquipTarget",
          data: { player: 1, equipment_id: bonesplitter.id, valid_targets: targets.map((target) => target.id) },
        },
        permanents: [bonesplitter, ...targets, ...lands],
        stateOverrides: {
          active_player: 1,
          priority_player: 1,
          phase: "PreCombatMain",
          combat: null,
          derived: { unique_authorized_submitter: 1 },
        },
      };
    }
    case "DeclareAttackers": {
      const attacker = battlefieldBears(604, 1, 8);
      return {
        waitingFor: {
          type: "DeclareAttackers",
          data: {
            player: 1,
            valid_attacker_ids: [attacker.id],
            declarer_valid_attacker_ids: [attacker.id],
            valid_attacker_ids_by_owner: { "1": [attacker.id] },
            valid_attack_targets: [{ type: "Player", data: 0 }],
            valid_attack_targets_by_attacker: { [String(attacker.id)]: [{ type: "Player", data: 0 }] },
            attacker_constraints: {},
          },
        },
        permanents: [attacker, ...lands],
        stateOverrides: {
          active_player: 1,
          priority_player: 1,
          phase: "DeclareAttackers",
          combat: combatState(),
          derived: { unique_authorized_submitter: 1 },
        },
      };
    }
    case "DeclareBlockers": {
      const attacker = battlefieldBears(605, 0, 9, true);
      const blocker = battlefieldBears(606, 1, 8);
      return {
        waitingFor: {
          type: "DeclareBlockers",
          data: {
            player: 1,
            valid_blocker_ids: [blocker.id],
            valid_block_targets: { [String(blocker.id)]: [attacker.id] },
            block_requirements: {},
            blocker_constraints: {},
            must_be_blocked_targets: {},
            block_capacities: { [String(blocker.id)]: 1 },
            block_draft_rooms: { [String(blocker.id)]: [1] },
          },
        },
        permanents: [attacker, blocker, ...lands],
        stateOverrides: {
          active_player: 0,
          priority_player: 1,
          phase: "DeclareBlockers",
          turn_number: 11,
          combat: combatState([{
            object_id: attacker.id,
            defending_player: 1,
            attack_target: { type: "Player", data: 1 },
            blocked: false,
            band_id: null,
          }]),
          derived: { unique_authorized_submitter: 1 },
        },
      };
    }
  }
}

function deliverPrompt(
  type: typeof drawerPromptTypes[number],
  stateOverrides?: Partial<GameState>,
) {
  const { waitingFor, permanents, currentTriggerEvent, life, stateOverrides: promptOverrides } = drawerPrompt(type);
  const extras = currentTriggerEvent ? { current_trigger_event: currentTriggerEvent } : {};
  const playerExtras = life === undefined ? {} : { life, life_gained_this_turn: 3 };
  act(() => useGameStore.setState((s) => ({
    waitingFor,
    gameState: s.gameState && ({
      ...s.gameState,
      ...extras,
      waiting_for: waitingFor,
      active_player: 1,
      priority_player: 1,
      turn_number: 10,
      players: s.gameState.players.map((player) =>
        player.id === 1 && life !== undefined ? ({ ...player, ...playerExtras } as Player) : player),
      battlefield: permanents.map((card) => card.id),
      objects: {
        ...s.gameState.objects,
        ...Object.fromEntries(permanents.map((card) => [card.id, { ...card, display_visible_to_viewer: true }])),
      },
      next_object_id: 615,
      ...promptOverrides,
      ...stateOverrides,
    } as GameState),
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
      setHands(viewer === "spectate" ? "spectate" : "online");
      if (viewer !== "spectate") useMultiplayerStore.setState({ activePlayerId: viewer });
      useUiStore.getState().setMobileHandOpen(true);
      const view = render(<MobileHandDrawer />);
      expect(useUiStore.getState().mobileHandOpen).toBe(true);

      deliverPrompt(type);

      expect(useUiStore.getState().mobileHandOpen).toBe(viewer !== 1);
      if (viewer !== 1) expect(drawerCard(REVEALED)).toBeInTheDocument();
      view.unmount();
    }
  });

  it("closes the controller's drawer but keeps the controlled seat's drawer open for DeclareAttackers", () => {
    for (const viewer of [0, 1] as const) {
      setHands("online");
      useMultiplayerStore.setState({ activePlayerId: viewer });
      useUiStore.getState().setMobileHandOpen(true);
      const view = render(<MobileHandDrawer />);
      expect(useUiStore.getState().mobileHandOpen).toBe(true);

      deliverPrompt("DeclareAttackers", {
        turn_decision_controller: 0,
        priority_player: 0,
        derived: { unique_authorized_submitter: 0 },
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

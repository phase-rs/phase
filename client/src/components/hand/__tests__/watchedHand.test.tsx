import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SPECTATOR_PLAYER_ID } from "../../../constants/game.ts";
import type { GameMode } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";
import { OpponentHand } from "../OpponentHand.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: (name: string) => ({ src: `${name}.png`, isLoading: false, isRotated: false, isFlip: false }),
}));

const HIDDEN = [401, 402];
const REVEALED = 403;

/** Seat 0 holds two cards nobody else sees and one revealed one, seat 1 a hidden one. */
function setHands(gameMode: GameMode) {
  // What the server sends a watcher in place of a hidden card.
  const hidden = [...HIDDEN, 501].map((id) =>
    ({ ...gameObjectFactory.withId(id).inHand().named("Hidden Card").build(), face_down: true, display_visible_to_viewer: false }));
  const revealed = { ...gameObjectFactory.withId(REVEALED).inHand().named("Grizzly Bears").build(), display_visible_to_viewer: true };
  setGameStoreForTest({
    gameMode,
    gameState: gameStateFactory
      .withPlayers(playerFactory.withId(0).build({ hand: [...HIDDEN, REVEALED] }), playerFactory.withId(1).build({ hand: [501] }))
      .withObjects(...hidden, revealed)
      .build(),
    legalActionsByObject: {},
  });
  const watching = gameMode === "spectate";
  useMultiplayerStore.setState({ isSpectator: watching, activePlayerId: watching ? SPECTATOR_PLAYER_ID : 0 });
}

const handCard = (id: number) => document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
const drawerCard = (id: number) => document.querySelector<HTMLElement>(`[data-drawer-card="${id}"]`)!;

beforeEach(() => {
  useUiStore.setState(useUiStore.getInitialState());
  usePreferencesStore.setState({ handSort: "none" });
});
afterEach(() => {
  cleanup();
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

  it("drops a card held on the phone once it is hidden", () => {
    setHands("spectate");
    render(<PlayerHand />);
    const hold = (objectId: number) => act(() => useUiStore.getState().setMobileHandGesture({
      objectId, phase: "drag", offsetX: 0, offsetY: -40, playable: false, castReady: false,
      sourceOrigin: { bottom: 180, centerX: 50, height: 140, rotation: 0, top: 40, width: 100 },
    }));
    hold(REVEALED);
    expect(document.querySelector("[data-held-hand-card]")).not.toBeNull();
    hold(HIDDEN[0]);
    expect(document.querySelector("[data-held-hand-card]")).toBeNull();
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

  it("changes nothing for a seated player, whatever the marks on their cards say", () => {
    setHands("online");
    act(() => useUiStore.getState().setMobileHandOpen(true));
    render(<><PlayerHand /><MobileHandDrawer /></>);

    for (const id of HIDDEN) {
      expect(handCard(id).querySelector("img")?.getAttribute("src")).toBe("Hidden Card.png");
      expect(handCard(id).style.pointerEvents).toBe("");
      expect(handCard(id).style.getPropertyValue("--tap-through-events")).toBe("");
      expect(drawerCard(id).tagName).toBe("BUTTON");
    }
    expect(screen.getAllByRole("button", { name: /^Move / }).length).toBeGreaterThan(0);
  });
});

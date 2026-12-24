import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { HandBadge } from "../HandBadge.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn(async () => undefined) }));
vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null }) }));

const cast = (id: number) =>
  ({ type: "CastSpell", data: { object_id: id, card_id: id, targets: [] } }) as GameAction;

/** An empty hand, one castable card in exile and one in the graveyard. */
function setWings() {
  const exiled = gameObjectFactory.withId(401).inExile().named("Plot Card").build();
  const buried = gameObjectFactory.withId(402).inGraveyard().named("Flashback Card").build();
  const player = playerFactory.withId(0).build({ graveyard: [buried.id] });
  const gameState = gameStateFactory
    .withPlayers(player, 1)
    .withObjects(exiled, buried)
    .priority()
    .build({ exile: [exiled.id] });
  setGameStoreForTest({
    gameState,
    gameMode: "local",
    pendingUndoId: null,
    legalActions: [cast(exiled.id), cast(buried.id)],
    legalActionsByObject: { [exiled.id]: [cast(exiled.id)], [buried.id]: [cast(buried.id)] },
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.setState(useUiStore.getInitialState());
  setWings();
});

afterEach(cleanup);

describe("hand drawer wings", () => {
  it("offers the drawer when only castable wings are held", () => {
    render(<HandBadge />);
    // The hand count stays true; the wings are counted beside it.
    expect(screen.queryByRole("button")?.textContent).toBe("Hand 0+2");
    fireEvent.click(screen.getByRole("button"));
    expect(useUiStore.getState().mobileHandOpen).toBe(true);
  });

  it("is gone with nothing to open, and where it keeps its place it can be neither seen nor pressed", () => {
    setGameStoreForTest({
      gameState: gameStateFactory.withPlayers(playerFactory.withId(0).build(), 1).priority().build({}),
      legalActions: [], legalActionsByObject: {},
    });
    const { container, rerender } = render(<HandBadge />);
    expect(container.childElementCount).toBe(0);
    rerender(<HandBadge keepsPlace />);
    expect(container.querySelector("button")).toHaveClass("invisible");
    // A transition would leave it on screen, and open to a press, while it ran.
    expect(container.querySelector("button")!.className).not.toContain("transition");
    // A player out of the game has no hand to come.
    act(() => setGameStoreForTest({ gameState: gameStateFactory.withPlayers(playerFactory.withId(0).build({ is_eliminated: true }), 1).priority().build({}) }));
    expect(container.childElementCount).toBe(0);
  });

  it("names the wing zones in its title, and each card that has no art", () => {
    useUiStore.getState().setMobileHandOpen(true);
    render(<MobileHandDrawer />);

    expect(screen.queryByText("Hand (0) · Exile (1) · Graveyard (1)")).not.toBeNull();
    expect(screen.queryByText("Plot Card")).not.toBeNull();
    expect(screen.queryByText("Flashback Card")).not.toBeNull();
  });

  it.each([
    { zone: "exile", id: 401 },
    { zone: "graveyard", id: 402 },
  ])("casts a castable $zone card from the drawer", ({ zone, id }) => {
    useUiStore.getState().setMobileHandOpen(true);
    render(<MobileHandDrawer />);

    const card = document.querySelector<HTMLElement>(`[data-drawer-wing="${zone}"] button`);
    expect(card).not.toBeNull();
    fireEvent.click(card!);

    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(cast(id));
    expect(useUiStore.getState().mobileHandOpen).toBe(false);
  });
});

import { afterEach, describe, expect, it } from "vitest";

import { buildObjectMap, gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { landingSpecFor } from "../landingSpec.ts";

const X = 7;
const Y = 8;

afterEach(() => {
  document.body.replaceChildren();
  useGameStore.getState().reset();
});

/** A laid-out card surface, since happy-dom reports zero size for every node. */
function surface(attributes: Record<string, string>): HTMLElement {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  Object.defineProperty(el, "offsetWidth", { configurable: true, value: 63 });
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: 88 });
  el.getBoundingClientRect = () => new DOMRect(300, 400, 63, 88);
  return el;
}

function seed(
  entries: Array<{ id: number; manaValue?: number; controller?: number }>,
  players = [0, 1] as number[],
): void {
  const objects = entries.map(({ id, controller = 0 }) =>
    gameObjectFactory.withId(id).controlledBy(controller).build());
  const manaValues: Record<string, number> = {};
  for (const { id, manaValue } of entries) {
    if (manaValue !== undefined) manaValues[id] = manaValue;
  }
  useGameStore.setState({
    gameState: buildGameState({
      players: buildPlayers(players),
      seat_order: players,
      objects: buildObjectMap(...objects),
      ...(Object.keys(manaValues).length > 0 && { derived: { mana_values: manaValues } }),
    }),
  });
}

describe("landingSpecFor", () => {
  it.each<[number | undefined, number, number, number]>([
    [undefined, 1.025, 0.96, 70],
    [0, 1.025, 0.96, 70],
    [3, 1.025, 0.96, 70],
    [4, 1.03, 0.95, 110],
    [5, 1.03, 0.95, 110],
    [6, 1.04, 0.93, 150],
    [10, 1.04, 0.93, 150],
  ])(
    "mana value %s lands on t^1.6 with a %s/%s press and %i specks",
    (manaValue, pressX, pressY, specks) => {
      seed([{ id: X, manaValue }]);
      expect(landingSpecFor(X)).toEqual({ power: 1.6, pressX, pressY, specks, dust: true });
    },
  );

  it("takes the small row from the card's own surface, with the viewer in seat 1 of a 3-player game", () => {
    // Viewer seat 1: the board keeps seat 1's own area outside the split panes.
    seed([{ id: X, manaValue: 6, controller: 1 }, { id: Y, manaValue: 6, controller: 2 }], [0, 1, 2]);
    const split = document.createElement("div");
    split.setAttribute("data-split-seats", "");
    document.body.appendChild(split);
    const ownArea = surface({ "data-play-surface": "1" });
    document.body.appendChild(ownArea);
    const ownCard = surface({ "data-permanent-card": String(X) });
    ownArea.appendChild(ownCard);
    const opponentPane = surface({ "data-play-surface": "2" });
    split.appendChild(opponentPane);
    const opponentCard = surface({ "data-permanent-card": String(Y) });
    opponentPane.appendChild(opponentCard);

    expect(landingSpecFor(X).dust).toBe(true);
    expect(landingSpecFor(Y).dust).toBe(false);

    // The surface itself answers, not the controller or a fixed seat: moving
    // seat 1's card into a split pane makes it dust-free.
    opponentPane.appendChild(ownCard);
    expect(landingSpecFor(X).dust).toBe(false);
  });

  it.each([
    { label: "seat 1's own area", controller: 1, own: true },
    { label: "seat 2's opponent pane", controller: 2, own: false },
    { label: "seat 0's opponent pane", controller: 0, own: false },
  ] as const)(
    "falls back to the controller's play surface while the card has no surface yet ($label)",
    ({ controller, own }) => {
      seed([{ id: X, manaValue: 6, controller }], [0, 1, 2]);
      const split = document.createElement("div");
      split.setAttribute("data-split-seats", "");
      document.body.appendChild(split);
      split.appendChild(surface({ "data-play-surface": "0" }));
      split.appendChild(surface({ "data-play-surface": "2" }));
      document.body.appendChild(surface({ "data-play-surface": "1" }));

      expect(landingSpecFor(X).dust).toBe(own);
    },
  );
});

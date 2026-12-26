import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameState, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHud } from "../PlayerHud.tsx";

/** The folded mana chip and the pips it opens count the same units: the
 *  ConvokePayment marker a convoked tap leaves in the pool (CR 702.51a: it pays
 *  a cost, it makes no mana) is in neither. */
describe("PlayerBar folded mana total", () => {
  beforeEach(() => {
    // A row wider than its box walks the fit ladder to its tightest rung (density 5),
    // where two or more pips fold behind the count chip.
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockReturnValue(1000);
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({
      gameMode: null,
      waitingFor: null,
      gameState: buildGameState({
        players: buildPlayers([
          {
            id: 0,
            mana_pool: {
              mana: [
                { color: "Green", source_id: 1, pip_id: 1, snow: false, restrictions: [] },
                { color: "Blue", source_id: 1, pip_id: 2, snow: false, restrictions: [] },
                // A Grizzly Bears tapped for convoke: a payment marker, not spendable mana.
                { color: "Green", source_id: 1, pip_id: 0, snow: false, restrictions: ["ConvokePayment"] },
              ],
            },
          },
          { id: 1 },
        ]),
      }),
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("counts two mana and shows two pips when the pool holds a ConvokePayment marker plus two real mana", async () => {
    render(<PlayerHud />);
    const chip = await screen.findByTestId("bar-folded-mana");
    expect(chip).toHaveTextContent("2");
    expect(chip).toHaveAccessibleName("2 mana");

    fireEvent.click(chip);
    const dialog = await screen.findByRole("dialog", { name: "Bar details" });
    const summary = dialog.querySelector<HTMLElement>("[data-mana-pool-summary]");
    expect(summary).not.toBeNull();
    const pips = Array.from(summary!.children);
    const pipTotal = pips.reduce((total, pip) => total + Number(pip.textContent), 0);
    expect(pipTotal).toBe(2);
    expect(Number(chip.textContent)).toBe(pipTotal);
  });
});

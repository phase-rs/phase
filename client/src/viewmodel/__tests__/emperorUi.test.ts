import { describe, expect, it } from "vitest";

import type { GameObject, GameState } from "../../adapter/types.ts";
import { abilityChoiceLabel } from "../costLabel.ts";
import { isEmperorAllySeat, isEmperorSeat } from "../gameStateView.ts";

describe("Emperor UI helpers", () => {
  const emperorState = {
    format_config: { format: "Emperor", team_based: false },
    derived: {
      teammates: {
        0: [1, 2],
        1: [0, 2],
        3: [4, 5],
      },
    },
  } as unknown as GameState;

  it("identifies emperor seats and unshared Emperor teammates", () => {
    expect(isEmperorSeat(emperorState, 1)).toBe(true);
    expect(isEmperorSeat(emperorState, 4)).toBe(true);
    expect(isEmperorSeat(emperorState, 0)).toBe(false);
    expect(isEmperorSeat(emperorState, 2)).toBe(false);
    expect(isEmperorSeat(emperorState, 3)).toBe(false);
    expect(isEmperorSeat(emperorState, 5)).toBe(false);

    expect(isEmperorAllySeat(emperorState, 0, 1)).toBe(true);
    expect(isEmperorAllySeat(emperorState, 0, 2)).toBe(true);
    expect(isEmperorAllySeat(emperorState, 0, 3)).toBe(false);
    expect(isEmperorAllySeat(emperorState, 0, 0)).toBe(false);

    const emperorCommanderState = {
      format_config: { format: "EmperorCommander", team_based: false },
      derived: { teammates: { 0: [1, 2], 1: [0, 2], 3: [4, 5] } },
    } as unknown as GameState;
    expect(isEmperorSeat(emperorCommanderState, 1)).toBe(true);
    expect(isEmperorSeat(emperorCommanderState, 4)).toBe(true);
    expect(isEmperorSeat(emperorCommanderState, 0)).toBe(false);
    expect(isEmperorAllySeat(emperorCommanderState, 0, 1)).toBe(true);
    expect(isEmperorAllySeat(emperorCommanderState, 0, 3)).toBe(false);

    const standardState = { format_config: { format: "Standard" }, derived: {} } as unknown as GameState;
    expect(isEmperorSeat(standardState, 1)).toBe(false);
    expect(isEmperorAllySeat(standardState, 0, 1)).toBe(false);
  });

  it("labels DeployCreature actions cleanly", () => {
    const label = abilityChoiceLabel(
      { type: "DeployCreature", data: { creature: 7, recipient: 1 } },
      { id: 7, name: "Grizzly Bears", card_types: { core_types: ["Creature"] }, keywords: [] } as unknown as GameObject,
    );
    expect(label.label).toBe("Deploy to Player 2");
  });
});

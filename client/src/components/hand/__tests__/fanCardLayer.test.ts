import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { GAME_Z } from "../../../constants/ui.ts";
import type { CardPhase } from "../../../game/cardGesture/state.ts";
import { useFanCardLayer } from "../handFanPresentation.ts";

const layer = (phase: CardPhase) => renderHook(() => useFanCardLayer(
  { phase, refusing: false },
  { position: 1, slimBar: true, expanded: false },
)).result.current.zIndex;

describe("useFanCardLayer beside the slim bar", () => {
  it.each(["Lifting", "Armed"] as const)("paints a card held in %s above the bar", (phase) => {
    expect(layer(phase)).toBeGreaterThan(GAME_Z.slimBar);
  });

  it.each(["Releasing", "Cancelled"] as const)("paints a card in %s behind the bar", (phase) => {
    expect(layer(phase)).toBeLessThan(GAME_Z.slimBar);
  });
});

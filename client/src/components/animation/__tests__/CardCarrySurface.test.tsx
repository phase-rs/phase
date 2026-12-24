import { act, cleanup, render, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useCardCarry } from "../../../animation/cardCarry.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { CardCarrySurface } from "../CardCarrySurface.tsx";

const initialSpeed = usePreferencesStore.getState().animationSpeedMultiplier;

afterEach(() => {
  cleanup();
  usePreferencesStore.setState({ animationSpeedMultiplier: initialSpeed });
});

describe("CardCarrySurface", () => {
  it("leaves no fan angle on the face when animation is switched off", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const carry = renderHook(() => useCardCarry(-13));
    const surface = (value = carry.result.current) => <CardCarrySurface carry={value}>face</CardCarrySurface>;
    const view = render(surface());
    const face = view.container.querySelector<HTMLElement>("[data-card-carry]")!;
    await waitFor(() => expect(face.style.transform).toContain("rotate(-13deg)"));

    act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }));
    view.rerender(surface());
    await waitFor(() => expect(face.style.transform).toBe("none"));
  });
});

import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { SplashScreen } from "../SplashScreen";

const splash = () => screen.queryByAltText("phase.rs")?.parentElement ?? null;

describe("SplashScreen", () => {
  it("covers the app while it loads, and lets clicks through once it starts to fade", async () => {
    const { rerender } = render(<SplashScreen progress={20} onComplete={vi.fn()} />);
    expect(splash()).not.toHaveStyle({ pointerEvents: "none" });

    rerender(<SplashScreen progress={100} onComplete={vi.fn()} />);
    await waitFor(() => expect(splash()).toHaveStyle({ pointerEvents: "none" }));
    await waitFor(() => expect(splash()).toBeNull());
  });
});

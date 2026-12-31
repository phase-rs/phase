import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppToast } from "../AppToast.tsx";
import { useAppNotificationStore } from "../../../stores/appToastStore.ts";

const stopNotice = { title: "Stop unconfirmed", description: "Press Stop again", persistent: true };

describe("AppToast", () => {
  beforeEach(() => {
    useAppNotificationStore.getState().clearNotification();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("positions a contextual notification at the supplied rendered-object anchor", () => {
    useAppNotificationStore.setState({
      notification: {
        title: "Action failed",
        description: "Engine error: ObjectId(200) must be blocked by 2 or more creatures",
        anchor: { x: 240, y: 320, placement: "above" },
      },
      expiresAt: Date.now() + 5_000,
    });

    render(<AppToast />);

    const toast = screen.getByRole("status");
    expect(toast).toHaveClass("z-[200]");
    expect(toast).toHaveStyle({ left: "240px", top: "320px" });
    expect(screen.getByText("Engine error: ObjectId(200) must be blocked by 2 or more creatures")).toBeInTheDocument();
  });

  it("restores the Stop notice when a later toast expires and lets the player close it", () => {
    vi.useFakeTimers();
    const { showNotification, clearNotification } = useAppNotificationStore.getState();
    const error = { title: "Action failed", description: "Pass reply lost" };
    showNotification(stopNotice);
    render(<AppToast />);
    expect(screen.getByText(stopNotice.title)).toBeInTheDocument();

    act(() => showNotification(error));
    expect(screen.getByText(error.description)).toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(5_000);
    });
    expect(screen.getByText(stopNotice.title)).toBeInTheDocument();

    act(() => clearNotification(error));
    act(() => {
      vi.advanceTimersByTime(5_000);
    });
    expect(useAppNotificationStore.getState().notification).toBe(stopNotice);

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });
});

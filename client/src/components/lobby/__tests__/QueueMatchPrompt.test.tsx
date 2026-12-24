import { beforeEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { QueueMatchPrompt } from "../QueueMatchPrompt";
import { useQueueStore } from "../../../stores/queueStore";

describe("QueueMatchPrompt", () => {
  beforeEach(() => {
    cleanup();
    useQueueStore.setState({
      status: "idle",
      format: null,
      originUrl: null,
      queueId: null,
      claimToken: null,
      pairId: null,
      role: null,
      gameCode: null,
      counts: {},
    });
  });

  it("prompts the host to host the table", () => {
    useQueueStore.setState({ status: "matched", role: "host", pairId: "p1" });
    render(<QueueMatchPrompt />);
    expect(screen.getByText("Opponent found — host the table?")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("waits for the guest's room code before enabling Play", () => {
    useQueueStore.setState({ status: "matched", role: "guest", pairId: "p1", gameCode: null });
    render(<QueueMatchPrompt />);
    expect(screen.getByText("Opponent found — waiting for the room code…")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("enables Play for the guest once the game code arrives", () => {
    useQueueStore.setState({ status: "matched", role: "guest", pairId: "p1", gameCode: "ABC123" });
    render(<QueueMatchPrompt />);
    expect(screen.getByText("Opponent found — join the table?")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(false);
  });
});

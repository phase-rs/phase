import { beforeEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";

import { QueueMatchPrompt } from "../QueueMatchPrompt";
import { useQueueStore } from "../../../stores/queueStore";

function LocationProbe() {
  const location = useLocation();
  return <output data-testid="location">{location.pathname}{location.search}</output>;
}

function renderPrompt(entry = "/") {
  return render(
    <MemoryRouter initialEntries={[entry]}>
      <LocationProbe />
      <QueueMatchPrompt />
      <Routes>
        <Route path="/" element={<div>Home</div>} />
        <Route path="/game/ai" element={<div>AI game</div>} />
        <Route path="/multiplayer" element={<div>Multiplayer</div>} />
      </Routes>
    </MemoryRouter>,
  );
}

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
      countsByServer: {},
      hostHandoffPending: false,
    });
  });

  it("prompts the host to host the table", () => {
    useQueueStore.setState({ status: "matched", role: "host", pairId: "p1" });
    renderPrompt();
    expect(screen.getByText("Opponent found — host the table?")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("waits for the guest's room code before enabling Play", () => {
    useQueueStore.setState({ status: "matched", role: "guest", pairId: "p1", gameCode: null });
    renderPrompt();
    expect(screen.getByText("Opponent found — waiting for the room code…")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("enables Play for the guest once the game code arrives", () => {
    useQueueStore.setState({ status: "matched", role: "guest", pairId: "p1", gameCode: "ABC123" });
    renderPrompt();
    expect(screen.getByText("Opponent found — join the table?")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("keeps the host handoff in the current document and marks it pending", async () => {
    useQueueStore.setState({
      status: "matched",
      role: "host",
      pairId: "p1",
      claimToken: "tok",
      format: "Standard",
      originUrl: "wss://broker.test",
      queueId: "h1",
    });
    renderPrompt();
    await userEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(screen.getByTestId("location")).toHaveTextContent("/multiplayer");
    expect(useQueueStore.getState().hostHandoffPending).toBe(true);
    expect(useQueueStore.getState().status).toBe("matched");
  });

  it("accepts a match from an AI game and keeps the handoff pending", async () => {
    useQueueStore.setState({
      status: "matched",
      role: "host",
      pairId: "p1",
      claimToken: "tok",
      format: "Standard",
      originUrl: "wss://broker.test",
      queueId: "h1",
    });
    renderPrompt("/game/ai");
    await userEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(screen.getByTestId("location")).toHaveTextContent("/multiplayer");
    expect(useQueueStore.getState().hostHandoffPending).toBe(true);
  });
});

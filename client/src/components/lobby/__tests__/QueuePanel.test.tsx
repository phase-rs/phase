import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";

import { QueuePanel } from "../QueuePanel";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { useQueueStore } from "../../../stores/queueStore";

describe("QueuePanel", () => {
  beforeEach(() => {
    cleanup();
    useMultiplayerStore.setState({ hostingServer: "wss://broker.test" });
    useQueueStore.setState({
      status: "idle",
      format: null,
      originUrl: null,
      countsByServer: {},
      queueId: null,
      claimToken: null,
      pairId: null,
      role: null,
      gameCode: null,
    });
  });

  it("renders static formats plus one rotating format and joins on click", async () => {
    const onPlay = vi.fn();
    render(
      <MemoryRouter>
        <QueuePanel enabled onPlay={onPlay} />
      </MemoryRouter>,
    );
    expect(screen.getByText("Standard")).toBeTruthy();
    expect(screen.getByText("Pioneer")).toBeTruthy();
    expect(screen.getByText("Modern")).toBeTruthy();
    await userEvent.click(screen.getByText("Standard"));
    expect(onPlay).toHaveBeenCalledWith("Standard", "wss://broker.test");
  });

  it("offers a local AI game while queued", () => {
    useQueueStore.setState({ status: "queued", format: "Standard", originUrl: "wss://broker.test" });
    render(
      <MemoryRouter>
        <QueuePanel enabled onPlay={() => {}} />
      </MemoryRouter>,
    );
    expect(screen.getByText("Play vs AI while waiting")).toBeTruthy();
  });

  it("renders nothing when the broker does not advertise the queue", () => {
    const { container } = render(
      <MemoryRouter>
        <QueuePanel enabled={false} onPlay={() => {}} />
      </MemoryRouter>,
    );
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    expect(container.textContent).toBe("");
  });

  it("shows the last counts for its server as soon as it opens", () => {
    useQueueStore.setState({
      countsByServer: {
        "wss://broker.test": { Standard: 4 },
        "wss://other.test": { Standard: 99 },
      },
    });
    render(
      <MemoryRouter>
        <QueuePanel enabled onPlay={() => {}} />
      </MemoryRouter>,
    );
    expect(screen.getByText(/Always available · 4 waiting/)).toBeTruthy();
    expect(screen.queryByText(/99/)).toBeNull();
  });
});

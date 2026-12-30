import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { AttachmentsDialog } from "../AttachmentsDialog.tsx";

function mount(playerId: number) {
  render(
    <AttachmentsDialog
      isOpen
      onClose={vi.fn()}
      host={{ type: "player", playerId }}
      attachmentIds={[]}
    />,
  );
}

describe("AttachmentsDialog host name", () => {
  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameMode: null });
    useMultiplayerStore.setState({ playerNames: new Map() });
  });

  it("names the enchanted player to a watcher instead of calling them You", () => {
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
    mount(0);

    expect(screen.getByRole("dialog", { name: "Ada" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "You" })).not.toBeInTheDocument();
  });

  it("falls back to the seat name for a watcher when the player has no lobby name", () => {
    useGameStore.setState({ gameMode: "spectate" });
    mount(0);

    expect(screen.getByRole("dialog", { name: "Seat 1" })).toBeInTheDocument();
  });

  it("still titles the viewer's own enchantments You", () => {
    useGameStore.setState({ gameMode: "ai" });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
    mount(0);

    expect(screen.getByRole("dialog", { name: "You" })).toBeInTheDocument();
  });

  it("names an opponent's enchantments instead of calling them You", () => {
    useGameStore.setState({ gameMode: "ai" });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Ada"], [1, "Grace"]]) });
    mount(1);

    expect(screen.getByRole("dialog", { name: "Grace" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "You" })).not.toBeInTheDocument();
  });
});

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import i18n from "i18next";

import { AdapterError, type EngineAdapter, type GameState, type WaitingFor } from "../../../adapter/types";
import type { DownloadResult } from "../../../services/fileDownload";
import { useGameStore } from "../../../stores/gameStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { useUiStore } from "../../../stores/uiStore";
import { FlowHelpNudge } from "../FlowHelpNudge";
import { HelpSheet } from "../HelpSheet";

const { downloadCurrentReplay } = vi.hoisted(() => ({ downloadCurrentReplay: vi.fn() }));
vi.mock("../../../services/replayExport.ts", () => ({ downloadCurrentReplay }));
const { exportAuthoritativeGameStateZip } = vi.hoisted(() => ({ exportAuthoritativeGameStateZip: vi.fn() }));
vi.mock("../../../services/gameStateExport.ts", () => ({
  copyGameStateDebugSnapshot: vi.fn(),
  exportAuthoritativeGameStateZip,
}));

describe("HelpSheet state export status", () => {
  beforeEach(() => {
    exportAuthoritativeGameStateZip.mockReset();
    useUiStore.setState({ helpSheetOpen: true });
    useGameStore.setState({
      gameState: { turn_number: 1 } as GameState,
      gameMode: "native-ai",
      adapter: { exportPersistenceState: vi.fn() } as unknown as EngineAdapter,
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
    useGameStore.setState({ gameState: null, gameMode: null, adapter: null });
  });

  async function clickExportState() {
    render(<HelpSheet />);
    fireEvent.click(screen.getByText("Export State"));
    return screen.findByText(/./, { selector: "p.text-emerald-300" });
  }

  it("shows the server's reason when the export is refused", async () => {
    exportAuthoritativeGameStateZip.mockRejectedValue(
      new AdapterError("REQUEST_FAILED", "too large to send: 300 bytes; at most 200 allowed", true),
    );

    expect(await clickExportState()).toHaveTextContent(
      "Could not export game state. too large to send: 300 bytes; at most 200 allowed",
    );
  });

  it("renders the refusal reason through the detail translation", async () => {
    const key = "help.status.exportFailedDetail";
    const shipped = i18n.getResource("en", "common", key) as string;
    i18n.addResource("en", "common", key, "Export refused ({{detail}}) — retry");
    try {
      exportAuthoritativeGameStateZip.mockRejectedValue(new AdapterError("REQUEST_FAILED", "too large to send", true));

      expect(await clickExportState()).toHaveTextContent("Export refused (too large to send) — retry");
    } finally {
      i18n.addResource("en", "common", key, shipped);
    }
  });

  it("still reports where a saved export landed", async () => {
    exportAuthoritativeGameStateZip.mockResolvedValue({
      kind: "saved", filename: "state.zip", path: "/home/u/Downloads/state.zip",
    });

    expect(await clickExportState()).toHaveTextContent("Exported to /home/u/Downloads/state.zip.");
  });
});

describe("HelpSheet replay export status", () => {
  beforeEach(() => {
    downloadCurrentReplay.mockReset();
    useUiStore.setState({ helpSheetOpen: true });
    // The only thing the Export Replay button is gated on.
    useGameStore.setState({ gameState: { turn_number: 1 } as GameState });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
    useGameStore.setState({ gameState: null });
  });

  async function clickExportReplay() {
    render(<HelpSheet />);
    fireEvent.click(screen.getByText("Export Replay"));
    return screen.findByText(/./, { selector: "p.text-emerald-300" });
  }

  it.each<[string, DownloadResult | null, string]>([
    [
      "a shell save reports the absolute path it landed on",
      { kind: "saved", filename: "replay.json", path: "/home/u/Downloads/replay.json" },
      "Exported to /home/u/Downloads/replay.json.",
    ],
    [
      "a browser save reports the filename it asked for",
      { kind: "saved", filename: "replay.json" },
      "Replay saved as replay.json.",
    ],
    [
      "a shell that never reported claims only that the export was requested",
      { kind: "requested", filename: "replay.json" },
      "Export requested — replay.json.",
    ],
    [
      "a failed download is not reported as a save",
      { kind: "failed", filename: "replay.json", path: "/home/u/Downloads/replay.json" },
      "Could not export the replay.",
    ],
    ["no recording says so", null, "No replay recording is available for this game."],
  ])("%s", async (_name, result, expected) => {
    downloadCurrentReplay.mockResolvedValue(result);

    expect(await clickExportReplay()).toHaveTextContent(expected);
  });

  it("stays silent when the user cancels the save picker", async () => {
    downloadCurrentReplay.mockRejectedValue(new DOMException("cancelled", "AbortError"));
    render(<HelpSheet />);

    fireEvent.click(screen.getByText("Export Replay"));
    // The rejection settles two microtasks out and React commits on a later
    // task; without this flush the assertion below passes with the AbortError
    // guard deleted.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(downloadCurrentReplay).toHaveBeenCalledOnce();
    expect(document.querySelector("p.text-emerald-300")).toBeNull();
  });
});

describe("HelpSheet shortcut entries", () => {
  beforeEach(() => {
    useUiStore.setState({ helpSheetOpen: true });
    useGameStore.setState({ gameState: { turn_number: 1 } as GameState });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
    useGameStore.setState({ gameState: null });
  });

  it("lists the Click Mode shortcut", () => {
    render(<HelpSheet />);

    const title = screen.getByText("Toggle Click Mode");
    expect(within(title.closest("article")!).getByText("K")).toBeInTheDocument();
  });
});

describe("HelpSheet prompt summary for a watcher", () => {
  const mulliganPrompt: WaitingFor = {
    type: "MulliganDecision",
    data: {
      pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }],
      free_first_mulligan: false,
    },
  };

  beforeEach(() => {
    useUiStore.setState({ helpSheetOpen: true });
    useGameStore.setState({
      gameState: { turn_number: 1 } as GameState,
      waitingFor: mulliganPrompt,
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
    useGameStore.setState({ gameState: null, gameMode: null, waitingFor: null });
  });

  it("tells a watcher another player is deciding, not that it is their own hand", () => {
    useGameStore.setState({ gameMode: "spectate" });
    render(<HelpSheet />);

    expect(screen.getByText("Waiting for another player to decide their opening hand.")).toBeInTheDocument();
    expect(screen.queryByText("Choose whether to keep this opening hand or take a mulligan.")).not.toBeInTheDocument();
  });

  it("still asks seat 0 to decide their own opening hand", () => {
    useGameStore.setState({ gameMode: "ai" });
    render(<HelpSheet />);

    expect(screen.getByText("Choose whether to keep this opening hand or take a mulligan.")).toBeInTheDocument();
    expect(screen.queryByText("Waiting for another player to decide their opening hand.")).not.toBeInTheDocument();
  });
});

describe("HelpSheet focus return", () => {
  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
    usePreferencesStore.setState({ dismissedFlowHelpNudge: false });
  });

  it("leaves focus in a field that took it while Help was open when Escape closes Help", () => {
    useUiStore.setState({ helpSheetOpen: false });
    render(
      <>
        <div data-focus-fallback="" tabIndex={-1} />
        <button type="button">Opener</button>
        <input aria-label="Card name" />
        <HelpSheet />
      </>,
    );
    screen.getByRole("button", { name: "Opener" }).focus();
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const field = screen.getByRole("textbox", { name: "Card name" });
    field.focus();

    fireEvent.keyDown(field, { key: "Escape" });

    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(field).toHaveFocus();
  });

  it("returns focus to a usable opener, not to the fallback", () => {
    useUiStore.setState({ helpSheetOpen: false });
    render(
      <div data-focus-fallback="" tabIndex={-1}>
        <button type="button">Opener</button>
        <HelpSheet />
      </div>,
    );
    const opener = screen.getByRole("button", { name: "Opener" });
    opener.focus();
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const search = screen.getByRole("dialog", { name: "Help & Shortcuts" }).querySelector("input")!;
    search.focus();

    fireEvent.keyDown(search, { key: "Escape" });

    expect(opener).toHaveFocus();
  });

  it.each<[string, (opener: HTMLElement) => void]>([
    ["disabled", (opener) => { (opener as HTMLButtonElement).disabled = true; }],
    ["hidden", (opener) => { opener.hidden = true; }],
  ])("falls back when the opener becomes %s while Help is open", (_state, hideOpener) => {
    useUiStore.setState({ helpSheetOpen: false });
    const view = render(
      <div data-focus-fallback="" tabIndex={-1}>
        <button type="button">Opener</button>
        <HelpSheet />
      </div>,
    );
    const fallback = view.container.querySelector<HTMLElement>("[data-focus-fallback]")!;
    const opener = screen.getByRole("button", { name: "Opener" });
    opener.focus();

    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const search = screen.getByRole("dialog", { name: "Help & Shortcuts" }).querySelector("input")!;
    search.focus();
    hideOpener(opener);

    fireEvent.keyDown(search, { key: "Escape" });

    expect(fallback).toHaveFocus();
  });

  it("falls back to the page focus target when the opener leaves as Help opens", () => {
    useUiStore.setState({ helpSheetOpen: false });
    usePreferencesStore.setState({ dismissedFlowHelpNudge: false });
    const Harness = () => {
      const dismissed = usePreferencesStore((s) => s.dismissedFlowHelpNudge);
      const helpOpen = useUiStore((s) => s.helpSheetOpen);
      return (
        <div data-focus-fallback="" tabIndex={-1}>
          {!dismissed && !helpOpen && <FlowHelpNudge />}
          <HelpSheet />
        </div>
      );
    };
    const view = render(<Harness />);
    const fallback = view.container.querySelector<HTMLElement>("[data-focus-fallback]")!;
    const learn = screen.getByRole("button", { name: "Learn Flow" });
    learn.focus();

    fireEvent.click(learn);
    expect(screen.getByRole("dialog", { name: "Help & Shortcuts" })).toBeInTheDocument();
    expect(learn).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Close help" }));
    expect(fallback).toHaveFocus();
  });
});

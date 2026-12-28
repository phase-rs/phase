/**
 * F1 — DebugPanel's server-published turn-rewind list.
 *
 * The Turn Checkpoints section has two independent sources now:
 *
 *   1. Server-published boundaries (`rewindTargets`), offered only when the
 *      installed adapter declares `TurnRewindCapability`. This is the desktop
 *      solo-vs-AI path, where the sidecar owns the state and a local restore
 *      would desync.
 *   2. The pre-existing browser-local `turnCheckpoints`, restored through
 *      `restoreGameState`, which only the in-browser engine supports.
 *
 * These tests pin that the two never cross: a wire session must not call
 * `restoreGameState`, and a local session must not send a wire frame.
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DebugPanel } from "../DebugPanel";
import type { GameMode } from "../../../stores/gameStore";
import { restoreGameState } from "../../../game/dispatch";
import { exportAuthoritativeGameStateZip, exportGameStateDebugZip } from "../../../services/gameStateExport";
import { buildGameState } from "../../../test/factories/gameStateFactory";

const sendRequestTakeback = vi.fn();

/** A stub shaped exactly like `WebSocketAdapter`'s capability surface. */
function rewindCapableAdapter() {
  return { supportsTakeback: true, supportsTurnRewind: true, sendRequestTakeback };
}

/** A P2P-shaped stub: a takeback transport that cannot address a turn. */
function rewindIncapableAdapter() {
  return {
    supportsTakeback: true,
    sendRequestTakeback,
    sendRespondTakeback: vi.fn(),
    sendCancelTakeback: vi.fn(),
  };
}

const storeState = {
  gameMode: "native-ai" as GameMode | null,
  turnCheckpoints: [] as unknown[],
  rewindTargets: [] as unknown[],
  gameState: null as unknown,
  adapter: null as unknown,
};

vi.mock("../../../stores/gameStore", () => ({
  canExportAuthoritativeState: (mode: GameMode | null) =>
    mode === "ai" || mode === "local" || mode === "native-ai",
  useGameStore: Object.assign(
    vi.fn((selector: (s: typeof storeState) => unknown) => selector(storeState)),
    { getState: () => storeState, setState: vi.fn() },
  ),
}));

const uiState = {
  debugPanelOpen: true,
  debugPanelTab: "console" as "console" | "actions",
  setDebugPanelTab: vi.fn(),
};

vi.mock("../../../stores/uiStore", () => ({
  useUiStore: Object.assign(
    vi.fn((selector: (s: typeof uiState) => unknown) => selector(uiState)),
    { getState: () => uiState, setState: vi.fn() },
  ),
}));

vi.mock("../../../hooks/usePlayerId", async (importOriginal) => {
  // Spread the real module so pure helpers added later (e.g.
  // resolveDeclareAttackersOwner, consumed by the attacker controls) keep
  // working; only the seat reads stay mocked.
  const actual = await importOriginal<typeof import("../../../hooks/usePlayerId")>();
  return {
    ...actual,
    usePlayerId: () => 0,
    usePerspectivePlayerId: () => 0,
  };
});
vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => vi.fn() }));
vi.mock("../../../game/dispatch", () => ({ restoreGameState: vi.fn(async () => null) }));
vi.mock("../../../audio/AudioManager", () => ({
  audioManager: { play: vi.fn(), diagnostics: () => "" },
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (k: string, o?: { detail?: string }) => (o?.detail ? `${k}|${o.detail}` : k) }),
}));
vi.mock("../../../services/cardNames", () => ({ getCardNames: async () => [] }));
vi.mock("../../../services/gameStateExport", () => ({
  copyGameStateDebugSnapshot: vi.fn(),
  exportAuthoritativeGameStateZip: vi.fn(),
  exportGameStateDebugZip: vi.fn(),
}));

beforeEach(() => {
  storeState.gameMode = "native-ai";
  storeState.turnCheckpoints = [];
  storeState.rewindTargets = [];
  storeState.gameState = { players: [{}, {}], seat_order: [0, 1] };
  storeState.adapter = null;
  uiState.debugPanelTab = "console";
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("DebugPanel — server-published turn rewind", () => {
  it("shows the native export failure reason", async () => {
    storeState.adapter = { exportPersistenceState: vi.fn() };
    vi.mocked(exportAuthoritativeGameStateZip).mockRejectedValueOnce(
      new Error("Failed to serialize authoritative game state: key must be a string"),
    );

    render(<DebugPanel />);
    fireEvent.click(screen.getByRole("button", { name: "debug.exportAuthoritative" }));

    expect(await screen.findByText(
      "help.status.exportFailedDetail|Failed to serialize authoritative game state: key must be a string",
    )).toBeInTheDocument();
    expect(exportAuthoritativeGameStateZip).toHaveBeenCalledWith(storeState.adapter);
  });

  it("downloads the viewer snapshot in multiplayer without requesting private state", async () => {
    storeState.gameMode = "online";
    storeState.gameState = buildGameState();
    storeState.adapter = { exportPersistenceState: vi.fn() };
    vi.mocked(exportGameStateDebugZip).mockResolvedValueOnce({ kind: "saved", filename: "snapshot.zip" });

    render(<DebugPanel />);
    expect(screen.getByRole("button", { name: "debug.exportAuthoritative" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "game:engineLost.exportClientSnapshot" }));

    expect(await screen.findByText("help.status.exported")).toBeInTheDocument();
    expect(exportGameStateDebugZip).toHaveBeenCalledWith(storeState.gameState);
    expect(exportAuthoritativeGameStateZip).not.toHaveBeenCalled();
  });

  it("renders the server's boundaries and asks the server to roll back to one", () => {
    storeState.adapter = rewindCapableAdapter();
    storeState.rewindTargets = [{ turn_number: 3, active_player: 1 }];

    render(<DebugPanel />);

    // At BASE_SHA this section rendered the "Restore needs the in-browser
    // engine" notice and no button existed at all.
    const button = screen.getByRole("button", { name: /Turn 3/ });
    fireEvent.click(button);

    // The exact payload is the contract with `server-core`'s `RewindTarget`.
    expect(sendRequestTakeback).toHaveBeenCalledWith({
      kind: "turn_start",
      turn_number: 3,
    });
    // A wire session must NEVER take the local restore path — that adapter's
    // `restoreState` throws.
    expect(restoreGameState).not.toHaveBeenCalled();
  });

  it("still uses the local checkpoint list for a browser solo game", () => {
    // Paired positive. Without a capability the local chain must be reached
    // exactly as before, proving the new branch is additive.
    storeState.gameMode = "ai";
    storeState.adapter = rewindIncapableAdapter();
    storeState.turnCheckpoints = [
      { state: { turn_number: 4, active_player: 0, seat_order: [0, 1] }, scope: "local-test-scope" },
    ];

    render(<DebugPanel />);

    fireEvent.click(screen.getByRole("button", { name: /Turn 4/ }));

    expect(restoreGameState).toHaveBeenCalledTimes(1);
    expect(sendRequestTakeback).not.toHaveBeenCalled();
  });

  it("renders neither list for a wire adapter without the capability", () => {
    // Hostile: a P2P-shaped adapter is wire-authoritative but cannot bind a
    // rollback request. It must fall through to the existing notice, not to a
    // button that no-ops.
    storeState.adapter = rewindIncapableAdapter();
    storeState.rewindTargets = [{ turn_number: 3, active_player: 1 }];

    render(<DebugPanel />);

    expect(screen.queryByRole("button", { name: /Turn 3/ })).toBeNull();
    expect(
      screen.getByText(
        "Restore needs the in-browser engine. Use Takeback to undo your last action.",
      ),
    ).toBeInTheDocument();
  });

  it("falls through to the existing chain on an honestly empty list", () => {
    // Hostile: an online table HAS the capability but a permanently empty list
    // (the server scopes turn rewind to a SingleUser sidecar). It must look
    // byte-identical to before rather than showing a dead empty list.
    storeState.gameMode = "online";
    storeState.adapter = rewindCapableAdapter();
    storeState.rewindTargets = [];

    render(<DebugPanel />);

    expect(
      screen.getByText(
        "Restore needs the in-browser engine. Use Takeback to undo your last action.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Turn / })).toBeNull();
  });
});

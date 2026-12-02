import { cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AiDecisionDiagnosticReceipt, GameAction, GameEvent } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { AiDecisionOverlay } from "../AiDecisionOverlay.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

const RECEIPT: AiDecisionDiagnosticReceipt = {
  semanticOwner: 1,
  authorizedActor: 1,
  selectedAction: { type: "PassPriority" },
  status: "direct",
  selectionExplanation: "",
  samplingTemperature: null,
  candidates: [
    {
      action: { type: "PassPriority" },
      objectName: null,
      details: [],
      rank: 1,
      isTopRanked: true,
      isSelected: true,
      score: null,
      weight: null,
      probability: null,
    },
  ],
};

const COLLAPSE = "Collapse AI decision details";
const CLOSE = "Close AI decision overlay";

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real floating AI-decision panel under Priority. The board stays live.
describe("AiDecisionOverlay global activation boundary", () => {
  const storeDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    storeDispatch.mockReset().mockResolvedValue([]);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  function mountOverlay() {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const onClose = vi.fn();
    renderWithShortcuts(<AiDecisionOverlay receipt={RECEIPT} visible onClose={onClose} />);
    return onClose;
  }

  it("exposes the panel as a non-modal dialog named by its title", () => {
    mountOverlay();
    const dialog = screen.getByRole("dialog", { name: "AI decision" });
    expect(dialog).not.toHaveAttribute("aria-modal");
    expect(dialog).toContainElement(screen.getByRole("button", { name: COLLAPSE }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: CLOSE }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each(["{Enter}", " "])("collapses the details from the focused toggle on %s", async (key) => {
    const user = userEvent.setup();
    mountOverlay();
    screen.getByRole("button", { name: COLLAPSE }).focus();

    await user.keyboard(key);

    expect(screen.getByRole("button", { name: "Expand AI decision details" })).toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("closes the panel from the focused close button on %s", async (key) => {
    const user = userEvent.setup();
    const onClose = mountOverlay();
    screen.getByRole("button", { name: CLOSE }).focus();

    await user.keyboard(key);

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the panel", ({ key, action }) => {
    mountOverlay();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
  });
});

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { dispatchAction } from "../../../game/dispatch.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildCopyTargetChoiceWaitingFor,
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { EnchantmentsBadge } from "../EnchantmentsBadge.tsx";
import { OpponentHud } from "../OpponentHud.tsx";
import { PlayerEnchantmentsDialog } from "../PlayerEnchantmentsDialog.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchInteraction: vi.fn(),
}));

vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => <img alt={cardName} />,
}));

function ShortcutHarness() {
  useKeyboardShortcuts();
  return null;
}

const AURA_ID = 101;
const initialPreferences = {
  followActiveOpponent: usePreferencesStore.getState().followActiveOpponent,
  opponentHudDensity: usePreferencesStore.getState().opponentHudDensity,
};

function seedControlledAuraChoice(seat: number, spectate = false, validTargets = [AURA_ID]) {
  const waitingFor = buildCopyTargetChoiceWaitingFor({
    data: { player: 1, source_id: 42, valid_targets: validTargets },
  });
  // Curse of Opulence: "Enchant player. Whenever enchanted player is attacked,
  // create a Gold token. Each opponent attacking that player does the same."
  // Reminder text: A Gold token is an artifact with
  // "Sacrifice this token: Add one mana of any color."
  const aura = buildGameObject({
    id: AURA_ID,
    name: "Curse of Opulence",
    owner: 1,
    controller: 1,
    attached_to: { type: "Player", data: 0 },
    card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura", "Curse"] },
  });
  useGameStore.setState({
    gameMode: spectate ? "spectate" : "online",
    gameState: buildGameState({
      active_player: 1,
      priority_player: 0,
      turn_decision_controller: 0,
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(aura),
      battlefield: [AURA_ID],
      waiting_for: waitingFor,
      derived: {
        unique_authorized_submitter: 0,
        auras_attached_to_player: { "0": [AURA_ID] },
      },
    }),
    waitingFor,
  });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: spectate });
}

describe("EnchantmentsBadge", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    useUiStore.setState({ enchantmentsDialogPlayer: null, focusedOpponent: 0, pendingAbilityChoice: null });
    usePreferencesStore.setState({ followActiveOpponent: false, opponentHudDensity: "comfortable" });
    vi.mocked(dispatchAction).mockReset();
    vi.mocked(dispatchAction).mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    useUiStore.setState({ enchantmentsDialogPlayer: null, focusedOpponent: null, pendingAbilityChoice: null });
    usePreferencesStore.setState(initialPreferences);
  });

  it("advertises a legal player Aura to the authorized turn controller", () => {
    seedControlledAuraChoice(0);
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.getAttribute("data-actionable")).toBe("true");
  });

  it("does not advertise the controlled seat's decision to that seat", () => {
    seedControlledAuraChoice(1);
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.hasAttribute("data-actionable")).toBe(false);
  });

  it("does not advertise a legal Aura choice to a spectator", () => {
    seedControlledAuraChoice(0, true);
    const waitingFor = buildCopyTargetChoiceWaitingFor({
      data: { player: 0, source_id: 42, valid_targets: [AURA_ID] },
    });
    useGameStore.setState((state) => ({
      waitingFor,
      gameState: state.gameState ? { ...state.gameState, waiting_for: waitingFor } : null,
    }));
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.hasAttribute("data-actionable")).toBe(false);
  });

  it("opens the Aura dialog from the badge and submits the controller's legal Curse copy source", () => {
    seedControlledAuraChoice(0);
    render(<><EnchantmentsBadge playerId={0} /><PlayerEnchantmentsDialog /></>);

    fireEvent.click(screen.getByRole("button"));
    const dialog = screen.getByRole("dialog");
    const curse = within(dialog).getByRole("img", { name: "Curse of Opulence" });
    expect(curse.closest('[role="button"]')).not.toBeNull();
    fireEvent.click(curse);

    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseTarget",
      data: { target: { Object: AURA_ID } },
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it.each([
    { label: "Enter", key: "Enter", input: "{Enter}" },
    { label: "Space", key: " ", input: " " },
  ])("keeps the hover preview passive and submits the controller's legal Curse from the dialog with $label", async ({ key, input }) => {
    const user = userEvent.setup();
    seedControlledAuraChoice(0);
    render(<><EnchantmentsBadge playerId={0} /><PlayerEnchantmentsDialog /><button>After preview</button></>);

    const badge = screen.getByRole("button", { name: "1 enchantment on this player" });
    fireEvent.mouseEnter(badge);
    const previewImage = screen.getByAltText("Curse of Opulence");
    const previewCard = previewImage.parentElement!;
    expect(previewCard.getAttribute("tabindex")).to.equal(null);
    expect(previewCard.closest("[inert]")).not.to.equal(null);
    fireEvent.keyDown(previewCard, { key });
    expect(vi.mocked(dispatchAction).mock.calls).to.deep.equal([]);

    await user.tab();
    expect(document.activeElement).to.equal(badge);
    await user.tab();
    expect(document.activeElement).to.equal(screen.getByRole("button", { name: "After preview" }));
    expect(vi.mocked(dispatchAction).mock.calls).to.deep.equal([]);

    fireEvent.click(badge);
    const dialog = screen.getByRole("dialog");
    const curse = within(dialog).getByRole("img", { name: "Curse of Opulence" });
    const dialogCard = curse.closest<HTMLElement>('[role="button"]');
    expect(dialogCard).not.to.equal(null);
    expect(dialogCard!.tabIndex).to.equal(0);
    dialogCard!.focus();
    await user.keyboard(input);

    expect(vi.mocked(dispatchAction).mock.calls).to.deep.equal([[{
      type: "ChooseTarget",
      data: { target: { Object: AURA_ID } },
    }]]);
    expect(screen.queryByRole("dialog")).to.equal(null);
  });

  it.each([
    { viewer: "controlled seat", seat: 1, spectate: false },
    { viewer: "spectator", seat: 0, spectate: true },
  ])("opens the Aura dialog but cannot submit a copy source as the $viewer", ({ seat, spectate }) => {
    seedControlledAuraChoice(seat, spectate);
    render(<><EnchantmentsBadge playerId={0} /><PlayerEnchantmentsDialog /></>);

    fireEvent.click(screen.getByRole("button"));
    const dialog = screen.getByRole("dialog");
    const curse = within(dialog).getByRole("img", { name: "Curse of Opulence" });
    expect(curse.closest('[role="button"]')).toBeNull();
    fireEvent.click(curse);
    fireEvent.keyDown(curse.parentElement!, { key: "Enter" });

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).toBe(dialog);
  });

  it.each([["Enter", "{Enter}"], ["Space", " "]])(
    "opens the Aura dialog on %s with the game shortcuts mounted, without toggling auto-pass",
    async (_name, key) => {
      // Priority is where Enter arms auto-pass and cancels the key's default, which
      // is what would stop the focused badge from being activated.
      seedControlledAuraChoice(0);
      const waitingFor = buildPriorityWaitingFor({ data: { player: 0 } });
      useGameStore.setState((state) => ({
        waitingFor,
        gameState: state.gameState ? { ...state.gameState, waiting_for: waitingFor } : null,
      }));
      const user = userEvent.setup();
      render(
        <>
          <ShortcutHarness />
          <EnchantmentsBadge playerId={0} />
          <PlayerEnchantmentsDialog />
        </>,
      );

      screen.getByRole("button").focus();
      await user.keyboard(key);

      expect(screen.queryByRole("dialog")).not.toBeNull();
      expect(dispatchAction).not.toHaveBeenCalled();
    },
  );

  it("does not cue or submit an Aura outside the engine's legal copy sources", () => {
    seedControlledAuraChoice(0, false, []);
    render(<><EnchantmentsBadge playerId={0} /><PlayerEnchantmentsDialog /></>);

    const badge = screen.getByRole("button");
    expect(badge.hasAttribute("data-actionable")).toBe(false);
    fireEvent.click(badge);
    const curse = within(screen.getByRole("dialog")).getByRole("img", { name: "Curse of Opulence" });
    expect(curse.closest('[role="button"]')).toBeNull();
    fireEvent.click(curse);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  describe.each(["comfortable", "compact"] as const)("focused opponent tabs in %s density", (density) => {
    it.each([
      { viewer: "authorized controller", seat: 0, spectate: false, actionable: true },
      { viewer: "controlled seat", seat: 1, spectate: false, actionable: false },
      { viewer: "spectator", seat: 0, spectate: true, actionable: false },
    ])("cues the legal Curse copy source only for the authorized viewer: $viewer", ({ seat, spectate, actionable }) => {
      seedControlledAuraChoice(seat, spectate);
      usePreferencesStore.setState({ opponentHudDensity: density });
      render(<OpponentHud />);

      const badge = screen.getByTestId("opponent-aura-badge-0");
      expect(badge.closest('button[data-player-hud="0"]')).not.toBeNull();
      expect(document.querySelectorAll("button[data-player-hud]").length).toBe(2);
      expect(badge.getAttribute("data-actionable")).toBe(actionable ? "true" : null);
      expect(badge.classList.contains("ring-lime-300")).toBe(actionable);
      expect(badge.classList.contains("ring-violet-300/70")).toBe(!actionable);
    });
  });
});

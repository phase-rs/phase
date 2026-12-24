import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { ChoiceModal } from "../ChoiceModal.tsx";
import { DialogHost } from "../DialogHost.tsx";

/**
 * The ability chooser is a keyboard-owned prompt: while it is up, Tab and
 * Shift+Tab must cycle its own controls instead of reaching the board's Pass
 * Priority button behind it. Focus belongs to the chooser until it closes, and
 * then returns to whatever had it when it opened. Peeking is the deliberate
 * exception — a dialog the player slid away must not cycle focus over hidden
 * controls, and its peek/restore control must stay tab-reachable.
 *
 * The dialog title/options are fictional: this is the shared `ChoiceModal`
 * focus contract, not a card ability.
 */

const BACKGROUND_LABEL = "Pass Priority";
const OPTION_ONE = "Activate Test Focus Row One";
const OPTION_TWO = "Activate Test Focus Row Two";

function chooser(onClose: () => void = vi.fn(), onChoose: (id: string) => void = vi.fn()) {
  return (
    <ChoiceModal
      title="Test Focus Chooser"
      options={[
        { id: "one", label: OPTION_ONE },
        { id: "two", label: OPTION_TWO },
      ]}
      onChoose={onChoose}
      onClose={onClose}
      autoFocusFirstOption
      trapFocus
    />
  );
}

// DialogHost subscribes to the real stores. A minimal non-null game state lets
// `useCanActForWaitingState` treat the local seat (0) as the actor so a
// `WaitingFor` genuinely anchors the host and makes it peekable.
const stubGameState = { turn_decision_controller: 0, active_player: 0 } as never;

beforeEach(() => {
  useGameStore.setState({ gameState: stubGameState });
  useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null });
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null });
  useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null });
});

describe("ChoiceModal focus trap", () => {
  it("cycles Tab and Shift+Tab through only the chooser's controls", async () => {
    render(
      <>
        <button type="button">{BACKGROUND_LABEL}</button>
        {chooser()}
      </>,
    );

    const background = screen.getByRole("button", { name: BACKGROUND_LABEL });
    const dialog = screen.getByRole("dialog");
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    // One more pass than there are tab stops proves the cycle wraps in both
    // directions rather than merely stopping at an edge.
    const stops = within(dialog).getAllByRole("button").length;
    const visited = new Set<HTMLElement>();
    for (const shiftKey of [false, true]) {
      for (let press = 0; press < stops + 1; press += 1) {
        fireEvent.keyDown(document.activeElement ?? document.body, { key: "Tab", shiftKey });
        const active = document.activeElement as HTMLElement;
        expect(dialog.contains(active)).toBe(true);
        expect(background).not.toHaveFocus();
        visited.add(active);
      }
    }

    // Every in-dialog control was actually reached — a trap that pinned focus
    // to one row and never moved would also satisfy "never leaves".
    expect(visited.size).toBe(stops);
  });

  it("returns focus to the opener when the chooser closes", async () => {
    const onClose = vi.fn();
    const harness = (open: boolean) => (
      <>
        <button type="button">{BACKGROUND_LABEL}</button>
        {open ? chooser(onClose) : null}
      </>
    );

    const view = render(harness(false));
    const opener = screen.getByRole("button", { name: BACKGROUND_LABEL });
    opener.focus();

    view.rerender(harness(true));
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    // Escape is the dialog's own dismissal path: the focus scope owns it while
    // focus is inside, and the chooser closes through `onClose`.
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    view.rerender(harness(false));
    await waitFor(() => expect(opener).toHaveFocus());
  });

  it("keeps the peek control in the tab cycle, and releases the trap while peeked", async () => {
    useGameStore.setState({
      waitingFor: { type: "ModeChoice", data: { player: 0 } } as never,
    });
    render(<DialogHost>{chooser()}</DialogHost>);

    const dialog = screen.getByRole("dialog");
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    const peek = within(dialog).getByRole("button", {
      name: "Move dialog out of the way",
    });
    const stops = within(dialog).getAllByRole("button").length;
    for (let press = 0; press < stops && document.activeElement !== peek; press += 1) {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Tab" });
    }
    expect(peek).toHaveFocus();

    fireEvent.click(peek);

    const restore = screen.getByRole("button", { name: "Restore dialog" });
    expect(restore).toBeInTheDocument();

    // The chooser is slid off-screen: its card is inert, so its controls are
    // out of the tab order and cannot be activated; Tab is no longer trapped.
    const hiddenRow = screen.getByRole("button", { name: OPTION_ONE });
    expect(hiddenRow.closest("[inert]")).not.toBeNull();
    expect(restore.closest("[inert]")).toBeNull();
    expect(fireEvent.keyDown(hiddenRow, { key: "Tab" })).toBe(true);

    // The restore control remains usable and brings the chooser back, whose
    // trap re-lands focus on its first row (the restore tab itself unmounts).
    restore.focus();
    expect(restore).toHaveFocus();
    fireEvent.click(restore);
    expect(
      screen.queryByRole("button", { name: "Restore dialog" }),
    ).not.toBeInTheDocument();
    await waitFor(() => expect(hiddenRow).toHaveFocus());
  });

  it("cannot commit a hidden row by keyboard while peeked, and can after Restore", async () => {
    const onChoose = vi.fn();
    useGameStore.setState({
      waitingFor: { type: "ModeChoice", data: { player: 0 } } as never,
    });
    render(<DialogHost>{chooser(vi.fn(), onChoose)}</DialogHost>);
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    const dialog = screen.getByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Move dialog out of the way" }),
    );
    const restore = screen.getByRole("button", { name: "Restore dialog" });

    const hiddenRow = screen.getByRole("button", { name: OPTION_ONE });
    expect(hiddenRow.closest("[inert]")).not.toBeNull();
    hiddenRow.focus();
    fireEvent.keyDown(hiddenRow, { key: "Enter" });
    fireEvent.keyUp(hiddenRow, { key: "Enter" });
    // A keyboard click (detail 0) is what Enter on a focused button produces.
    fireEvent.click(hiddenRow, { detail: 0 });
    expect(onChoose).not.toHaveBeenCalled();

    // The restore control stays reachable and works.
    expect(restore.closest("[inert]")).toBeNull();
    restore.focus();
    expect(restore).toHaveFocus();
    fireEvent.click(restore);

    await waitFor(() => expect(hiddenRow).toHaveFocus());
    expect(hiddenRow.closest("[inert]")).toBeNull();
    fireEvent.click(hiddenRow, { detail: 0 });
    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("one");
  });
});

describe("ChoiceModal return focus through peek and a vanished opener", () => {
  const PEEK_LABEL = "Move dialog out of the way";

  it("returns to the opener after peek, Restore and close", async () => {
    useGameStore.setState({
      waitingFor: { type: "ModeChoice", data: { player: 0 } } as never,
    });
    const onClose = vi.fn();
    const harness = (open: boolean) => (
      <>
        <button type="button">{BACKGROUND_LABEL}</button>
        <DialogHost>{open ? chooser(onClose) : null}</DialogHost>
      </>
    );
    const view = render(harness(false));
    const opener = screen.getByRole("button", { name: BACKGROUND_LABEL });
    opener.focus();
    view.rerender(harness(true));
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: PEEK_LABEL }));
    const restore = screen.getByRole("button", { name: "Restore dialog" });
    restore.focus();
    fireEvent.click(restore);
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    view.rerender(harness(false));

    // Not the body, and not the (now removed) Restore button.
    await waitFor(() => expect(opener).toHaveFocus());
  });

  it.each(["opener", "fallback"] as const)(
    "closing with Escape on the Restore button returns focus to the %s",
    async (target) => {
      useGameStore.setState({
        waitingFor: { type: "ModeChoice", data: { player: 0 } } as never,
      });
      const onClose = vi.fn();
      const harness = (stage: "closed" | "open" | "gone") => (
        <div data-focus-fallback="" tabIndex={-1}>
          {/* The opener stays for the first case and leaves as the chooser opens for the second. */}
          {target === "opener" || stage === "closed" ? (
            <button type="button">{BACKGROUND_LABEL}</button>
          ) : null}
          <DialogHost>{stage === "open" ? chooser(onClose) : null}</DialogHost>
        </div>
      );
      const view = render(harness("closed"));
      const fallback = view.container.querySelector<HTMLElement>("[data-focus-fallback]")!;
      const opener = screen.getByRole("button", { name: BACKGROUND_LABEL });
      opener.focus();
      view.rerender(harness("open"));
      await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

      fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: PEEK_LABEL }));
      const restore = screen.getByRole("button", { name: "Restore dialog" });
      restore.focus();
      expect(restore).toHaveFocus();

      // Escape straight from Restore: the scope is off while peeked, so nothing
      // but the shell itself can hand focus back before the button is removed.
      fireEvent.keyDown(restore, { key: "Escape" });
      expect(onClose).toHaveBeenCalledTimes(1);
      // Closing the prompt removes the chooser and resets the host's peek in one
      // commit, so no restored scope is left to hand focus back.
      act(() => {
        useGameStore.setState({ waitingFor: null });
        view.rerender(harness("gone"));
      });

      await waitFor(() => expect(target === "opener" ? opener : fallback).toHaveFocus());
    },
  );

  // Every way a peeked chooser can go away while its Restore tab holds focus
  // ends with the shell unmounting, and focus must reach the opener each time,
  // not only on Escape. The unmount paths differ in what else changes in the
  // same commit, so each is driven the way the page drives it.
  describe("closing from the Restore tab by any path", () => {
    type Close = (view: ReturnType<typeof render>, harness: (open: boolean) => ReactElement) => void;

    const paths: Array<[string, Close]> = [
      // Escape, or a source that stopped offering the action (the page drops
      // the prompt): the chooser leaves while the waiting prompt is unchanged.
      ["the prompt is dropped with the engine prompt unchanged", (view, harness) => {
        act(() => view.rerender(harness(false)));
      }],
      // Undo (Z), a restore or a store reset: the engine prompt changes in the
      // same commit that removes the chooser, which also resets the peek.
      ["undo or a store reset changes the prompt and drops the chooser together", (view, harness) => {
        act(() => {
          useGameStore.setState({ waitingFor: null });
          view.rerender(harness(false));
        });
      }],
    ];

    async function openPeekedWithRestoreFocused() {
      useGameStore.setState({
        waitingFor: { type: "ModeChoice", data: { player: 0 } } as never,
      });
      const harness = (open: boolean) => (
        <div data-focus-fallback="" tabIndex={-1}>
          <button type="button">{BACKGROUND_LABEL}</button>
          <button type="button">Elsewhere</button>
          <DialogHost>{open ? chooser() : null}</DialogHost>
        </div>
      );
      const view = render(harness(false));
      const opener = screen.getByRole("button", { name: BACKGROUND_LABEL });
      opener.focus();
      view.rerender(harness(true));
      await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());
      fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: PEEK_LABEL }));
      const restore = screen.getByRole("button", { name: "Restore dialog" });
      restore.focus();
      expect(restore).toHaveFocus();
      return { view, harness, opener };
    }

    it.each(paths)("returns focus to the opener when %s", async (_name, close) => {
      const { view, harness, opener } = await openPeekedWithRestoreFocused();
      close(view, harness);
      await waitFor(() => expect(opener).toHaveFocus());
    });

    it("leaves focus where the player moved it", async () => {
      const { view, harness } = await openPeekedWithRestoreFocused();
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      elsewhere.focus();
      act(() => view.rerender(harness(false)));
      expect(elsewhere).toHaveFocus();
    });
  });

  it("falls back to the page's focus fallback when the opener left as the chooser opened", async () => {
    const harness = (stage: "closed" | "open") => (
      <div data-focus-fallback="" tabIndex={-1}>
        {stage === "closed" ? <button type="button">{BACKGROUND_LABEL}</button> : null}
        {stage === "open" ? chooser() : null}
      </div>
    );
    const view = render(harness("closed"));
    const fallback = view.container.querySelector<HTMLElement>("[data-focus-fallback]")!;
    screen.getByRole("button", { name: BACKGROUND_LABEL }).focus();

    // The opener is removed in the same commit that opens the chooser (a hand
    // drawer or zone viewer that closes as it launches the prompt).
    view.rerender(harness("open"));
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    view.rerender(harness("closed"));
    await waitFor(() => expect(fallback).toHaveFocus());
  });
});

describe("DialogHost resets peek for a new chooser prompt", () => {
  it("shows the chooser again when another prompt opens while one is peeked", async () => {
    const actions = [{ type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } }] as never;
    useUiStore.getState().setPendingAbilityChoice({ objectId: 1, actions });
    render(<DialogHost>{chooser()}</DialogHost>);
    await waitFor(() => expect(screen.getByRole("button", { name: OPTION_ONE })).toHaveFocus());

    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Move dialog out of the way" }),
    );
    expect(screen.getByRole("button", { name: "Restore dialog" })).toBeInTheDocument();
    // The keyboard hook reads the host's peek through this store flag.
    expect(useUiStore.getState().abilityChoicePeeked).toBe(true);

    // Same permanent again: the store still holds a chooser, but it is a new one.
    act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 1, actions }));

    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Restore dialog" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: OPTION_ONE }).closest("[inert]")).toBeNull();
    expect(useUiStore.getState().abilityChoicePeeked).toBe(false);
  });
});

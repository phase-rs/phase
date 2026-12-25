import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DialogHost, isClickThroughWaitingFor } from "../DialogHost.tsx";
import { DialogShell } from "../DialogShell.tsx";
import { AssistPaymentUI } from "../../mana/AssistPaymentUI.tsx";
import { director } from "../../../animation/director.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { GAME_Z_LAYER } from "../../../constants/ui.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import type { WaitingFor } from "../../../adapter/types.ts";

function setWaitingFor(waitingFor: WaitingFor | null) {
  useGameStore.setState({ waitingFor });
}

// Minimal gameState stub: `useCanActForWaitingState` short-circuits to false
// when `gameState` is null, so every test that expects the local player to
// be the actor needs a non-null state. The hook only reads
// `turn_decision_controller` and `active_player`, both 0 here so player 0
// (default PLAYER_ID) qualifies as the local actor.
const stubGameState = {
  turn_decision_controller: 0,
  active_player: 0,
} as never;

const damageAssignmentWaitingStates: WaitingFor[] = [
  {
    type: "AssignCombatDamage",
    data: {
      player: 0,
      attacker_id: 10,
      total_damage: 4,
      blockers: [{ blocker_id: 20, lethal_minimum: 2 }],
      trample: null,
      defending_player: 1,
      attack_target: { type: "Player", data: 1 },
    },
  },
  {
    type: "AssignBlockerDamage",
    data: {
      player: 0,
      blocker_id: 20,
      total_damage: 2,
      attackers: [10, 11],
    },
  },
];

describe("DialogHost", () => {
  beforeEach(() => {
    useGameStore.setState({ gameState: stubGameState });
  });
  afterEach(() => {
    cleanup();
    setWaitingFor(null);
    useGameStore.setState({ gameState: null });
    useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null, answeredPrompt: null });
  });

  it("hides the peek-restore tab while the dialog is visible (un-peeked)", () => {
    setWaitingFor({ type: "ModeChoice", data: { player: 0 } } as never);
    render(
      <DialogHost>
        <DialogShell title="t">
          <div />
        </DialogShell>
      </DialogHost>,
    );
    expect(screen.queryByLabelText("Restore dialog")).not.toBeInTheDocument();
  });

  it("toggles peek when the shell's peek button is clicked", () => {
    setWaitingFor({ type: "ModeChoice", data: { player: 0 } } as never);
    render(
      <DialogHost>
        <DialogShell title="t">
          <div />
        </DialogShell>
      </DialogHost>,
    );

    fireEvent.click(screen.getByLabelText("Move dialog out of the way"));
    expect(screen.getByLabelText("Restore dialog")).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Restore dialog"));
    expect(screen.queryByLabelText("Restore dialog")).not.toBeInTheDocument();
  });

  it("does not render the peek tab for non-dialog WaitingFor types", () => {
    setWaitingFor({ type: "Priority", data: { player: 0 } } as never);
    render(
      <DialogHost>
        <DialogShell title="t">
          <div />
        </DialogShell>
      </DialogHost>,
    );
    fireEvent.click(screen.getByLabelText("Move dialog out of the way"));
    expect(screen.queryByLabelText("Restore dialog")).not.toBeInTheDocument();
  });

  it("does not establish a viewport-blocking wrapper when the opponent is the waiting player (regression)", () => {
    // Opponent (player 1) is searching their library; local player is 0.
    // The host MUST NOT wrap children in `fixed inset-0 z-40`, otherwise
    // the empty overlay swallows pointer events and the local viewer can't
    // hover/zoom cards while spectating.
    setWaitingFor({ type: "SearchLibrary", data: { player: 1 } } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").not.toMatch(/fixed/);
  });

  it("anchors convoke mana payment at z-40 but stays click-through via pointer-events (regression)", () => {
    // CR 702.51a / CR 702.126a: a convoke/improvise spell enters `ManaPayment`
    // with `convoke_mode` set, and the caster taps creatures/artifacts on the
    // battlefield to pay. The host MUST anchor the panel in its `fixed inset-0
    // z-40` stacking context (otherwise framer-motion's transform demotes an
    // un-anchored host to a z-auto context that paints BELOW the board's z-10
    // grid, burying the pay panel behind the HUD/hand). Click-through is
    // achieved with `pointer-events: none` so board taps still reach the
    // creatures/artifacts; the panel's own controls re-enable events.
    setWaitingFor({
      type: "ManaPayment",
      data: { player: 0, convoke_mode: "Convoke" },
    } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.className ?? "").toMatch(/z-40/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it("restores host pointer events during convoke when a UI modal is open (#1532)", () => {
    // Issue #1532: convoke payment is click-through so board taps reach creatures,
    // but an ability picker opened mid-payment (mana dork + convoke-eligible) must
    // stay interactive — not inherit pointer-events:none from the host.
    setWaitingFor({
      type: "ManaPayment",
      data: { player: 0, convoke_mode: "Convoke" },
    } as never);
    useUiStore.setState({
      pendingAbilityChoice: {
        objectId: 41,
        actions: [{ type: "TapForConvoke", data: { object_id: 41, mana_type: "Green" } }],
      },
    });
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.className ?? "").toMatch(/z-40/);
    expect(wrapper?.style.pointerEvents).not.toBe("none");
  });

  it("anchors plain (manual) mana payment but leaves it click-through so board taps reach lands", () => {
    // Manual payment of plain mana requires the player to tap their own lands and
    // click mana-pool pips on the board BEHIND the panel. The host stays anchored
    // at `fixed inset-0 z-40` (so the panel can't be trapped beneath the board) but
    // goes click-through via `pointer-events: none` so those board taps land — even
    // without `convoke_mode`. (Reverting Part A flips pointerEvents back to "" here.)
    setWaitingFor({
      type: "ManaPayment",
      data: { player: 0 },
    } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.className ?? "").toMatch(/z-40/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it("keeps plain mana payment peekable so it can be slid off overlapped lands", () => {
    // Any ManaPayment panel (manual plain, convoke, improvise) is bottom-anchored
    // and can overlap the lands the player must tap — so it stays peekable even
    // while click-through. Before Part A, a non-convoke ManaPayment was click-through
    // but NOT peekable, so the peek tab never appeared here.
    setWaitingFor({
      type: "ManaPayment",
      data: { player: 0 },
    } as never);
    render(
      <DialogHost>
        <DialogShell title="t">
          <div />
        </DialogShell>
      </DialogHost>,
    );
    fireEvent.click(screen.getByLabelText("Move dialog out of the way"));
    expect(screen.getByLabelText("Restore dialog")).toBeInTheDocument();
  });

  it("suppresses plain mana payment click-through while a UI dialog is open", () => {
    // A UI dialog opened mid-payment (e.g. a mana-ability picker) renders inside the
    // host; leaving the host click-through would make its buttons dead. So even for
    // plain ManaPayment, an open `pendingAbilityChoice` restores host pointer events.
    setWaitingFor({
      type: "ManaPayment",
      data: { player: 0 },
    } as never);
    useUiStore.setState({
      pendingAbilityChoice: {
        objectId: 7,
        actions: [{ type: "TapForConvoke", data: { object_id: 7, mana_type: "Green" } }],
      },
    });
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.style.pointerEvents).not.toBe("none");
  });

  it("anchors battlefield sacrifice choices but leaves them click-through", () => {
    setWaitingFor({
      type: "EffectZoneChoice",
      data: {
        player: 0,
        cards: [1],
        count: 1,
        source_id: 99,
        effect_kind: "Sacrifice",
        zone: "Battlefield",
        destination: null,
      },
    } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.className ?? "").toMatch(/z-40/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it.each([
    { type: "UntapChoice", data: { player: 0, candidates: [1] } },
    { type: "ChooseUntapSubset", data: { player: 0, group: [1, 2], max: 1 } },
  ] as const)("anchors native $type board choices but leaves them click-through", (waitingFor) => {
    setWaitingFor(waitingFor as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it("anchors ward sacrifice choices but leaves them click-through", () => {
    setWaitingFor({
      type: "WardSacrificeChoice",
      data: {
        player: 0,
        permanents: [1],
        pending_effect: {},
        remaining: 1,
      },
    } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.className ?? "").toMatch(/z-40/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it.each(damageAssignmentWaitingStates)("anchors the $type prompt above combat arrows", (waitingFor) => {
    setWaitingFor(waitingFor);
    const { container } = render(
      <DialogHost>
        <div data-testid="damage-assignment" />
      </DialogHost>,
    );

    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper).toHaveClass("fixed", "inset-0", GAME_Z_LAYER.dialogHost);
    expect(wrapper).not.toHaveClass(GAME_Z_LAYER.combatArrow);
  });

  it("keeps all-target retarget dialogs interactive", () => {
    // CR 115.7: a single target is selected on the battlefield, but an `All`
    // retarget uses RetargetChoiceModal. The host must not make that modal's
    // target cards and Confirm button inherit `pointer-events: none`.
    setWaitingFor({
      type: "RetargetChoice",
      data: {
        player: 0,
        stack_entry_index: 0,
        scope: { type: "All" },
        current_targets: [{ Object: 71 }],
        slots: [],
        slot_pools: [],
        legal_new_targets: [{ Object: 27 }, { Object: 43 }],
      },
    });
    const { container } = render(
      <DialogHost>
        <div data-testid="retarget-modal" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.style.pointerEvents).not.toBe("none");
  });

  it("leaves single-pick object selection click-through and keeps multi-pick selection interactive", () => {
    // CR 608.2d: a single-pick resolution choice (`max: 1`) is a board pick, so the
    // host must let board and HUD clicks through. A multi-pick selection renders
    // ProliferateModal, whose toggles and Confirm need the host's pointer events.
    const selection = (max: number | undefined): WaitingFor => ({
      type: "ChooseObjectsSelection",
      data: {
        player: 0,
        eligible: [{ Object: 7 }, { Player: 1 }],
        min: 1,
        ...(max === undefined ? {} : { max }),
      },
    });

    expect(isClickThroughWaitingFor(selection(1))).toBe(true);
    setWaitingFor(selection(1));
    const single = render(
      <DialogHost>
        <div data-testid="object-selection" />
      </DialogHost>,
    );
    const singleWrapper = single.container.firstElementChild as HTMLElement | null;
    expect(singleWrapper?.style.pointerEvents).toBe("none");
    single.unmount();

    for (const max of [2, undefined]) {
      expect(isClickThroughWaitingFor(selection(max)), `max ${max}`).toBe(false);
      setWaitingFor(selection(max));
      const multi = render(
        <DialogHost>
          <div data-testid="object-selection" />
        </DialogHost>,
      );
      const multiWrapper = multi.container.firstElementChild as HTMLElement | null;
      expect(multiWrapper?.style.pointerEvents, `max ${max}`).not.toBe("none");
      multi.unmount();
    }
  });

  it("resets peek to false when WaitingFor changes (regression)", () => {
    setWaitingFor({ type: "ModeChoice", data: { player: 0 } } as never);
    render(
      <DialogHost>
        <DialogShell title="t">
          <div />
        </DialogShell>
      </DialogHost>,
    );

    fireEvent.click(screen.getByLabelText("Move dialog out of the way"));
    expect(screen.getByLabelText("Restore dialog")).toBeInTheDocument();

    act(() => {
      setWaitingFor({ type: "ReplacementChoice", data: { player: 0 } } as never);
    });
    expect(screen.queryByLabelText("Restore dialog")).not.toBeInTheDocument();
  });

  it("does not apply a peek slide transform while the dialog is visible but un-peeked (#2427)", () => {
    // Framer-motion keeps a residual CSS transform whenever `animate` is set —
    // even at `{ x: 0, y: 0 }` — which breaks range inputs in bottom panels.
    // The slide transform must only be active while `peeked` is true.
    setWaitingFor({ type: "ChooseXValue", data: { player: 0, max: 3 } } as never);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.style.transform ?? "").toBe("");
  });

  it("treats every in-scope cancel flow as click-through so GamePage mounts TargetingOverlay", () => {
    // Cancel-01: GamePage mounts <TargetingOverlay /> iff isClickThroughWaitingFor
    // is true (GamePage.tsx). Each in-scope flow keeps its Cancel button in that
    // overlay, so a flow missing from the predicate renders no prompt and no Cancel
    // in production - while TargetingOverlay.test.tsx stays green because it mounts
    // the overlay directly. EquipTarget and spell targeting reach the predicate via
    // CLICK_THROUGH set membership; crew/saddle/station via getBoardChoiceView.
    const inScopeWaitingStates: WaitingFor[] = [
      { type: "EquipTarget", data: { player: 0, equipment_id: 10, valid_targets: [21] } },
      {
        type: "CrewVehicle",
        data: { player: 0, vehicle_id: 20, crew_power: 2, eligible_creatures: [21] },
      },
      {
        type: "SaddleMount",
        data: { player: 0, mount_id: 40, saddle_power: 2, eligible_creatures: [21] },
      },
      {
        type: "StationTarget",
        data: { player: 0, spacecraft_id: 30, eligible_creatures: [21] },
      },
      { type: "TargetSelection", data: { player: 0 } } as never,
    ];
    for (const waitingFor of inScopeWaitingStates) {
      expect(isClickThroughWaitingFor(waitingFor), waitingFor.type).toBe(true);
    }
  });

  it("anchors equip target selection but leaves it click-through so board picks and Cancel stay reachable", () => {
    // Cancel-01: without CLICK_THROUGH membership the host anchors a `fixed inset-0`
    // overlay with pointer events enabled that swallows the board taps the equip
    // pick needs - and GamePage never mounts the overlay carrying the prompt and
    // the engine-gated Cancel. (Reverting the set entry flips pointerEvents to "" here.)
    setWaitingFor({
      type: "EquipTarget",
      data: { player: 0, equipment_id: 10, valid_targets: [21] },
    });
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.className ?? "").toMatch(/fixed/);
    expect(wrapper?.style.pointerEvents).toBe("none");
  });

  it("keeps the entry-blocking attacker choice click-through so board picks reach the board", () => {
    // CR 509.4: the chooser clicks an attacker on the battlefield; a host-wrapped
    // overlay would swallow the board click and the prompt would dead-end.
    const waitingFor: WaitingFor = {
      type: "EntryBlockingAttackerChoice",
      data: { player: 0, object_id: 42, valid_attackers: [10, 11] },
    };
    expect(isClickThroughWaitingFor(waitingFor)).toBe(true);

    setWaitingFor(waitingFor);
    const { container } = render(
      <DialogHost>
        <div data-testid="child" />
      </DialogHost>,
    );
    const wrapper = container.firstElementChild as HTMLElement | null;
    expect(wrapper?.style.pointerEvents).toBe("none");
  });
});

describe("DialogHost around an answered prompt", () => {
  const asked: WaitingFor = { type: "AssignBlockerDamage", data: { player: 0, blocker_id: 20, total_damage: 2, attackers: [10, 11] } };
  const priority: WaitingFor = { type: "Priority", data: { player: 0 } };

  beforeEach(() => {
    useGameStore.setState({ gameState: stubGameState });
    setWaitingFor(asked);
  });
  afterEach(() => {
    cleanup();
    setWaitingFor(null);
    useGameStore.setState({ gameState: null });
    useUiStore.setState({ answeredPrompt: null, enchantmentsDialogPlayer: null });
  });

  const shown = () => screen.getByTestId("prompt").parentElement!;
  const faded = () => shown().className;
  const expectOutOfReach = () => {
    expect(faded()).toContain("opacity-0");
    expect(shown().hasAttribute("inert")).toBe(true);
  };
  const expectInReach = () => {
    expect(faded()).not.toContain("opacity-0");
    expect(shown().hasAttribute("inert")).toBe(false);
  };
  const mount = () => render(<DialogHost><div data-testid="prompt" /></DialogHost>);

  it("puts it out of sight and reach, through the next board", () => {
    mount();
    expect(shown().hasAttribute("inert")).toBe(false);

    act(() => useUiStore.setState({ answeredPrompt: asked }));
    expect(faded()).toContain("opacity-0");
    expect(shown().hasAttribute("inert")).toBe(true);

    act(() => setWaitingFor(priority));
    expect(faded()).toContain("opacity-0");
  });

  // CR 702.132a: the chosen helper answers, and the prompt has no `player` field.
  it("fades the Assist payment panel the helper answered, and leaves the next payment usable", async () => {
    const owed: WaitingFor = { type: "AssistPayment", data: { caster: 1, chosen: 0, max_generic: 2 } };
    const before = gameStateFactory.withPlayers(0, 1).priority(1).onTurn(3).build();
    const after = { ...before, waiting_for: { type: "Priority" as const, data: { player: 1 } } };
    const animating: { end?: () => void } = {};
    const played = vi.spyOn(director, "play").mockImplementation(() => new Promise<void>((resolve) => {
      animating.end = resolve;
    }));
    // Fan Favorite's helper taps Ancient Tomb for {2}: the Tomb deals its controller 2 damage.
    const submitAction = vi.fn().mockResolvedValue({ events: [{ type: "LifeChanged", data: { player_id: 0, amount: -2 } }] });
    useGameStore.setState({
      adapter: buildEngineAdapterMock(before, {
        submitAction,
        getSnapshot: vi.fn(async () => ({ state: after, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() })),
      }),
      gameMode: "ai", gameState: { ...before, waiting_for: owed }, lastCommittedSeq: 0,
    });
    setWaitingFor(owed);
    abandonPendingDispatches();
    render(<DialogHost><AssistPaymentUI /></DialogHost>);
    const commit = () => screen.getByRole("button", { name: /pay/i });
    fireEvent.change(screen.getByRole("spinbutton"), { target: { value: "2" } });
    const panel = commit();

    await act(async () => { fireEvent.click(panel); });
    await vi.waitFor(() => expect(played).toHaveBeenCalled());
    expect(submitAction).toHaveBeenCalledWith({ type: "CommitAssistPayment", data: { generic: 2 } }, 0);

    expect(useGameStore.getState().waitingFor).toBe(owed);
    expect(panel.closest(".opacity-0")).not.toBeNull();
    expect(panel.closest("[inert]")).not.toBeNull();

    await act(async () => { animating.end?.(); });
    await vi.waitFor(() => expect(useGameStore.getState().waitingFor).toEqual(after.waiting_for));
    act(() => setWaitingFor({ type: "AssistPayment", data: { caster: 1, chosen: 0, max_generic: 1 } }));

    // At once: the host would drop the mark by itself after a second.
    expect(commit().closest("[inert], .opacity-0")).toBeNull();
    abandonPendingDispatches();
    played.mockRestore();
    useGameStore.setState({ adapter: null, gameMode: null });
  });

  it("leaves a board-target prompt's overlay as it was", () => {
    const targeting = { type: "TargetSelection", data: { player: 0 } } as unknown as WaitingFor;
    setWaitingFor(targeting);
    mount();

    act(() => useUiStore.setState({ answeredPrompt: targeting }));

    expect(faded()).not.toContain("opacity-0");
  });

  it("forgets the answer after the exit, however fast the prompts change", () => {
    vi.useFakeTimers();
    try {
      mount();
      act(() => useUiStore.setState({ answeredPrompt: asked }));
      for (let i = 0; i < 4; i++) {
        act(() => setWaitingFor({ ...priority }));
        act(() => { vi.advanceTimersByTime(350); });
      }
      expect(useUiStore.getState().answeredPrompt).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  const outOfReach = (element: Element) => element.closest("[inert], .opacity-0") != null;
  const mountWithViewer = (onClick = vi.fn()) =>
    render(
      <DialogHost viewers={<button type="button" data-testid="viewer" onClick={onClick} />}>
        <div data-testid="prompt" />
      </DialogHost>,
    );

  it("keeps it out of reach while a viewer the player opens is in use", () => {
    const onClick = vi.fn();
    mountWithViewer(onClick);
    act(() => useUiStore.setState({ answeredPrompt: asked }));

    act(() => useUiStore.setState({ enchantmentsDialogPlayer: 0 }));
    expect(shown().hasAttribute("inert")).toBe(true);
    expect(faded()).toContain("opacity-0");
    expect(outOfReach(screen.getByTestId("viewer"))).toBe(false);
    fireEvent.click(screen.getByTestId("viewer"));
    expect(onClick).toHaveBeenCalledTimes(1);

    act(() => setWaitingFor(priority));
    expect(faded()).toContain("opacity-0");
    expect(shown().hasAttribute("inert")).toBe(true);
    expect(outOfReach(screen.getByTestId("viewer"))).toBe(false);
  });

  it("lets Escape close a viewer, and not the answered prompt", () => {
    const closePrompt = vi.fn();
    const closeViewer = vi.fn();
    render(
      <DialogHost viewers={<DialogShell title="Viewer" onClose={closeViewer}>cards</DialogShell>}>
        <DialogShell title="Choose" onClose={closePrompt}>body</DialogShell>
      </DialogHost>,
    );
    act(() => useUiStore.setState({ answeredPrompt: asked }));

    fireEvent.keyDown(window, { key: "Escape" });

    expect(closeViewer).toHaveBeenCalledTimes(1);
    expect(closePrompt).not.toHaveBeenCalled();
  });

  it("does the same with a viewer already open, and after it closes", () => {
    useUiStore.setState({ enchantmentsDialogPlayer: 0 });
    mountWithViewer();

    act(() => useUiStore.setState({ answeredPrompt: asked }));
    expect(shown().hasAttribute("inert")).toBe(true);
    expect(outOfReach(screen.getByTestId("viewer"))).toBe(false);

    act(() => useUiStore.setState({ enchantmentsDialogPlayer: null }));
    expect(faded()).toContain("opacity-0");
    expect(shown().hasAttribute("inert")).toBe(true);
  });

  it("keeps it hidden under another seat's prompt", () => {
    mount();
    act(() => useUiStore.setState({ answeredPrompt: asked }));

    act(() => setWaitingFor({ ...asked, data: { ...asked.data, player: 1 } } as WaitingFor));

    expect(faded()).toContain("opacity-0");
  });

  it("shows a prompt an undo puts back after the next board", () => {
    mount();
    act(() => useUiStore.setState({ answeredPrompt: asked }));
    act(() => setWaitingFor(priority));
    expectOutOfReach();

    act(() => setWaitingFor({ ...asked }));

    expectInReach();
  });

  it("shows the next prompt", () => {
    mount();
    act(() => useUiStore.setState({ answeredPrompt: asked }));
    expectOutOfReach();

    act(() => setWaitingFor({ ...asked }));

    expectInReach();
  });

  it.each([
    [1, "a short fade"],
    [0, "no fade at all"],
  ])("at animation speed %s goes with %s", (speed) => {
    usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    mount();

    act(() => useUiStore.setState({ answeredPrompt: asked }));

    expect(faded()).toContain("opacity-0");
    expect(faded().includes("transition-opacity duration-150")).toBe(speed > 0);
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });

  it("gives a prompt that stands after all its focus back, at full strength", () => {
    render(<DialogHost><button type="button" data-testid="prompt" /></DialogHost>);
    const option = screen.getByTestId("prompt");
    act(() => option.focus());

    act(() => useUiStore.setState({ answeredPrompt: asked }));
    expectOutOfReach();
    // jsdom leaves focus on an inert element; a browser drops it to the page.
    act(() => option.blur());
    act(() => useUiStore.setState({ answeredPrompt: null }));

    expect(document.activeElement).toBe(option);
    expectInReach();
    expect(faded()).not.toContain("transition-opacity");
  });

  it("shows a prompt an undo puts back before the exit is over, with its focus", () => {
    render(<DialogHost><button type="button" data-testid="prompt" /></DialogHost>);
    const option = screen.getByTestId("prompt");
    act(() => option.focus());
    act(() => useUiStore.setState({ answeredPrompt: asked }));
    expectOutOfReach();
    act(() => option.blur());
    expect(document.activeElement).not.toBe(option);

    // Undone before the next board lands, so the dialog never unmounts.
    act(() => setWaitingFor({ ...asked }));
    expect(document.activeElement).toBe(option);

    expectInReach();
  });

  it("ignores Escape on a dialog whose answer is in flight", () => {
    const onClose = vi.fn();
    render(<DialogHost><DialogShell title="Choose" onClose={onClose}>body</DialogShell></DialogHost>);

    act(() => useUiStore.setState({ answeredPrompt: asked }));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();

    act(() => useUiStore.setState({ answeredPrompt: null }));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

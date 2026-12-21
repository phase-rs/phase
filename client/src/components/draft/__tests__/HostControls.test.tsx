/**
 * Host administration controls read the POD SESSION phase, not the local
 * client's screen.
 *
 * `HostControls` administers the pod; `draftPodScreen` is a local, per-viewer
 * rendering concern (a viewer can hide the Bo3 intergame overlay without the pod
 * changing at all). Gating a host control on whether the host personally happens
 * to be sideboarding — still less on whether they have hidden that screen — would
 * be the same layering error the derived-screen change removes, inverted.
 *
 * Every fixture below carries a LIVE `sideboardPrompt` alongside
 * `phase: "matchInProgress"`, so the two authorities disagree
 * (`draftPodScreen(fixture) === "betweenGames"`). Without that, swapping
 * `HostControls`'s `s.phase` selector to `draftPodScreen` — exactly the silent
 * move this file exists to catch — would leave every row green.
 */

import { cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PairingView, SeatPublicView } from "../../../adapter/draft-adapter";
import type { NativeDraftReadings, OverrideOffer } from "../../../adapter/server-draft-adapter";
import type { DraftShellTopAction } from "../../chrome/ShellContext";
import { HostControls, useHostDraftTopActions } from "../HostControls";

const { draftState } = vi.hoisted(() => ({
  draftState: {
    role: "host" as string | null,
    transport: "p2p" as string | null,
    seatIndex: 0 as number | null,
    phase: "matchInProgress",
    paused: false,
    sideboardPrompt: {
      matchId: "m1",
      gameNumber: 2,
      score: { p0_wins: 1, p1_wins: 0, draws: 0 },
      loserSeat: 1,
      timerMs: 0,
    } as unknown,
    playDrawPrompt: null as unknown,
    nativeReadings: null as NativeDraftReadings | null,
    view: {
      pod_policy: "Casual",
      seats: [
        { seat_index: 1, display_name: "Alice", is_bot: false, connected: true },
      ],
    } as unknown,
    pairings: [
      {
        round: 1,
        table: 1,
        seat_a: 0,
        name_a: "Host",
        seat_b: 1,
        name_b: "Alice",
        match_id: "m1",
        status: "InProgress",
        winner_seat: null,
        score_a: 1,
        score_b: 0,
      },
    ],
    advanceRound: vi.fn(),
    requestPause: vi.fn(),
    requestResume: vi.fn(),
    overrideMatchResult: vi.fn(),
    replaceSeatWithBot: vi.fn(),
    leave: vi.fn(),
  },
}));

// The spread keeps the real `draftPodScreen` / `intergamePromptKey` exports
// resolvable, so a future edit importing one into `HostControls` runs against
// the shipped rule rather than throwing on a missing export.
vi.mock("../../../stores/multiplayerDraftStore", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../stores/multiplayerDraftStore")>()),
  useMultiplayerDraftStore: (selector: (state: typeof draftState) => unknown) => selector(draftState),
}));

const defaultEndDraftAction: DraftShellTopAction = {
  id: "end-draft",
  label: "End Draft",
  tone: "danger",
  onClick: vi.fn(),
};

function makeEndDraftAction(
  overrides: Partial<DraftShellTopAction> = {},
): DraftShellTopAction {
  return {
    ...defaultEndDraftAction,
    onClick: vi.fn(),
    ...overrides,
  };
}

function HostControlsHarness({
  endDraftAction = defaultEndDraftAction,
}: {
  endDraftAction?: DraftShellTopAction;
}) {
  const draftTopActions = useHostDraftTopActions({
    enabled: draftState.phase === "drafting",
    endDraftAction,
  });
  return <HostControls
    draftTopActions={draftTopActions}
    endDraftAction={endDraftAction}
  />;
}

describe("HostControls", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  beforeEach(() => {
    draftState.role = "host";
    draftState.phase = "matchInProgress";
    draftState.sideboardPrompt = {
      matchId: "m1",
      gameNumber: 2,
      score: { p0_wins: 1, p1_wins: 0, draws: 0 },
      loserSeat: 1,
      timerMs: 0,
    };
    draftState.paused = false;
    draftState.requestPause.mockClear();
    draftState.requestResume.mockClear();
    draftState.leave.mockClear();
    defaultEndDraftAction.onClick = vi.fn();
  });

  // H1a — pinning row (not red-first: the fixture states `phase` directly). It
  // records the DECISION that this gate reads the pod-session phase.
  it("keeps Override match result available during the Bo3 intergame window", () => {
    render(<HostControlsHarness />);

    // REVERT-FAILING: narrow `showOverride` to exclude `matchInProgress`, or swap
    // the component's `s.phase` selector to `draftPodScreen`.
    expect(screen.getByText("Override Result")).toBeInTheDocument();
  });

  // H1b — its own row: one row asserting both predicates could not say which moved.
  it("keeps Kick / replace seat available during the Bo3 intergame window", () => {
    render(<HostControlsHarness />);

    // REVERT-FAILING: narrow `showKickReplace` to exclude `matchInProgress`, or
    // swap the component's `s.phase` selector to `draftPodScreen`.
    expect(screen.getByText("Kick + Replace")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Replace Alice with Bot" })).toBeInTheDocument();
  });

  // H2 — sibling/negative. The Pause control is the paired positive, so the two
  // absences are real absences rather than a component that returned `null` for
  // an unrelated reason (the `role !== "host"` early return, or the all-false one).
  it("hides both controls outside a match, while still rendering the drafting control", () => {
    draftState.phase = "drafting";
    draftState.sideboardPrompt = null;
    render(<HostControlsHarness />);

    expect(screen.getByRole("button", { name: "Pause Draft" })).toBeInTheDocument();
    expect(screen.queryByText("Override Result")).toBeNull();
    expect(screen.queryByText("Kick + Replace")).toBeNull();
  });

  // H3 — the role gate. Reach-guard: the same fixture rendered Override in H1a.
  it("renders nothing for a guest", () => {
    draftState.role = "guest";
    const { container } = render(<HostControlsHarness />);

    expect(container).toBeEmptyDOMElement();
  });

  // H4 — the host never loses its pod-level release on this screen. This is what
  // makes "the overlay holds until the host acts or the pod session moves" true
  // rather than "holds indefinitely".
  it("keeps End Draft available on the intergame screen and while drafting", () => {
    render(<HostControlsHarness />);
    // REVERT-FAILING: add `"matchInProgress"` to `showEndDraft`'s exclusion list.
    expect(screen.getByRole("button", { name: "End Draft" })).toBeInTheDocument();

    cleanup();
    draftState.phase = "drafting";
    draftState.sideboardPrompt = null;
    render(<HostControlsHarness />);
    expect(screen.getByRole("button", { name: "Pause Draft" })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "End Draft" })).toHaveLength(1);
  });

  it("memoizes responsive pause/resume around the injected page end action", () => {
    draftState.phase = "drafting";
    draftState.sideboardPrompt = null;
    const endDraftAction = makeEndDraftAction();
    const { result, rerender } = renderHook(
      ({ enabled, action }) => useHostDraftTopActions({
        enabled,
        endDraftAction: action,
      }),
      { initialProps: { enabled: true, action: endDraftAction } },
    );

    expect(result.current.map(({ id, label, tone }) => ({ id, label, tone })))
      .toEqual([
        { id: "pause-resume", label: "Pause Draft", tone: "neutral" },
        { id: "end-draft", label: "End Draft", tone: "danger" },
      ]);
    expect(result.current[1]).toBe(endDraftAction);
    const first = result.current;
    rerender({ enabled: true, action: endDraftAction });
    expect(result.current).toBe(first);
    result.current[0].onClick();
    expect(draftState.requestPause).toHaveBeenCalledOnce();

    draftState.paused = true;
    rerender({ enabled: true, action: endDraftAction });
    expect(result.current[0]).toMatchObject({
      id: "pause-resume",
      label: "Resume Draft",
      tone: "emerald",
    });
    result.current[0].onClick();
    expect(draftState.requestResume).toHaveBeenCalledOnce();
  });

  it("gates responsive draft actions when disabled, in other phases, or guest", () => {
    draftState.phase = "drafting";
    const endDraftAction = makeEndDraftAction();
    const { result, rerender } = renderHook(
      ({ enabled }) => useHostDraftTopActions({ enabled, endDraftAction }),
      { initialProps: { enabled: false } },
    );
    expect(result.current).toEqual([]);

    rerender({ enabled: true });
    expect(result.current).toHaveLength(2);
    draftState.role = "guest";
    rerender({ enabled: true });
    expect(result.current).toEqual([]);
    draftState.role = "host";
    draftState.phase = "matchInProgress";
    rerender({ enabled: true });
    expect(result.current).toEqual([]);
    draftState.phase = "deckbuilding";
    rerender({ enabled: true });
    expect(result.current).toHaveLength(1);
    expect(result.current[0]).toBe(endDraftAction);
    expect(result.current.some(({ id }) => id === "pause-resume")).toBe(false);
  });

  it("forwards the supplied page action through responsive and floating controls", () => {
    draftState.phase = "drafting";
    draftState.sideboardPrompt = null;
    const endDraftAction = makeEndDraftAction();
    const { result } = renderHook(() => useHostDraftTopActions({
      enabled: true,
      endDraftAction,
    }));

    expect(result.current[1]).toBe(endDraftAction);
    render(
      <HostControls
        draftTopActions={result.current}
        endDraftAction={endDraftAction}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "End Draft" }));
    expect(endDraftAction.onClick).toHaveBeenCalledOnce();
    expect(draftState.leave).not.toHaveBeenCalled();

    cleanup();
    draftState.phase = "matchInProgress";
    render(<HostControls draftTopActions={[]} endDraftAction={endDraftAction} />);
    fireEvent.click(screen.getByRole("button", { name: "End Draft" }));
    expect(endDraftAction.onClick).toHaveBeenCalledTimes(2);
    expect(draftState.leave).not.toHaveBeenCalled();
  });

  it("renders a mapped deckbuilding end action only once", () => {
    draftState.phase = "deckbuilding";
    draftState.sideboardPrompt = null;
    const endDraftAction = makeEndDraftAction();
    const { rerender } = render(
      <HostControls
        draftTopActions={[endDraftAction]}
        endDraftAction={endDraftAction}
      />,
    );

    const endButtons = screen.getAllByRole("button", { name: "End Draft" });
    expect(endButtons).toHaveLength(1);
    fireEvent.click(endButtons[0]);
    expect(endDraftAction.onClick).toHaveBeenCalledOnce();
    expect(draftState.leave).not.toHaveBeenCalled();

    const disabledEndDraftAction = {
      ...endDraftAction,
      disabled: true,
    };
    rerender(
      <HostControls
        draftTopActions={[disabledEndDraftAction]}
        endDraftAction={disabledEndDraftAction}
      />,
    );
    expect(screen.getByRole("button", { name: "End Draft" })).toBeDisabled();
  });

  it("forwards the page action disabled state in both presentations", () => {
    draftState.phase = "drafting";
    draftState.sideboardPrompt = null;
    const endDraftAction = makeEndDraftAction({ disabled: true });
    const { result } = renderHook(() => useHostDraftTopActions({
      enabled: true,
      endDraftAction,
    }));

    expect(result.current[1]).toBe(endDraftAction);
    render(
      <HostControls
        draftTopActions={result.current}
        endDraftAction={endDraftAction}
      />,
    );
    expect(screen.getByRole("button", { name: "End Draft" })).toBeDisabled();

    cleanup();
    draftState.phase = "matchInProgress";
    render(<HostControls draftTopActions={[]} endDraftAction={endDraftAction} />);
    expect(screen.getByRole("button", { name: "End Draft" })).toBeDisabled();
  });
});

describe("HostControls on a native pod", () => {
  const base = {
    transport: draftState.transport,
    seatIndex: draftState.seatIndex,
    phase: draftState.phase,
    view: draftState.view,
    nativeReadings: draftState.nativeReadings,
    pairings: draftState.pairings,
    sideboardPrompt: draftState.sideboardPrompt,
  };

  /** A seat spelled as core publishes it: an open seat is unnamed and disconnected. */
  function seat(seatIndex: number, displayName: string, overrides: Partial<SeatPublicView> = {}): SeatPublicView {
    return {
      seat_index: seatIndex,
      display_name: displayName,
      is_bot: false,
      connected: displayName !== "",
      has_submitted_deck: false,
      pick_status: "NotDrafting",
      active_pack_count: 0,
      drafted_card_count: 0,
      face_up_draft_cards: [],
      ...overrides,
    };
  }

  function bot(seatIndex: number): SeatPublicView {
    return seat(seatIndex, `Seat ${seatIndex + 1}`, { is_bot: true, connected: true });
  }

  function pairing(matchId: string, a: SeatPublicView, b: SeatPublicView, status: PairingView["status"] = "Pending"): PairingView {
    return {
      round: 1, table: 1, seat_a: a.seat_index, name_a: a.display_name, seat_b: b.seat_index, name_b: b.display_name,
      match_id: matchId, status, winner_seat: null, score_a: null, score_b: null,
    };
  }

  /**
   * The readings the server publishes beside a host's view after the lobby,
   * with the host's offers: each offered pairing's results, and the round an
   * Advance would open where the server takes one.
   */
  function offers(replace: number[], results: OverrideOffer[] = [], advance?: number): NativeDraftReadings {
    return {
      start: { filled_seats: [], start: "PastLobby" },
      host_offers: {
        replace_seats: replace,
        override_matches: results.map(({ match_id }) => match_id),
        override_results: results,
        ...(advance === undefined ? {} : { advance_round: advance }),
      },
    };
  }

  /** The pairing whose match id and status line read `line`. */
  const pairingRow = (line: string) => screen.getByText(line).parentElement!;
  const buttonNames = (element: HTMLElement) => within(element).getAllByRole("button").map((node) => node.textContent);

  /** Readings with no host offers: a guest's shape. */
  const START_ONLY: NativeDraftReadings = { start: { filled_seats: [], start: "PastLobby" } };

  const HOST = seat(0, "Host");
  const ALICE = seat(1, "Alice");
  /** Host, Alice, a bot, and an open seat. */
  const SEATS = [HOST, ALICE, bot(2), seat(3, "")];

  function nativeView(options: { seats?: SeatPublicView[]; flow?: "FifoAsync"; podPolicy?: "Casual" | "Competitive" } = {}) {
    return {
      pod_policy: options.podPolicy ?? "Competitive",
      seats: options.seats ?? SEATS,
      pairings: [] as PairingView[],
      ...(options.flow ? { flow: options.flow } : {}),
    };
  }

  function show(
    phase: string,
    view: ReturnType<typeof nativeView>,
    published: NativeDraftReadings | null,
    placement?: "floating" | "compact",
    pairings: PairingView[] = [],
  ) {
    draftState.phase = phase;
    draftState.view = { ...view, pairings };
    draftState.pairings = pairings as typeof draftState.pairings;
    draftState.nativeReadings = published;
    cleanup();
    return render(<HostControls draftTopActions={[]} endDraftAction={defaultEndDraftAction} placement={placement} />);
  }

  const disclosure = () => screen.getByRole("button", { name: "Host Controls" });
  const replaceButtons = () => screen.queryAllByRole("button", { name: /^Replace / }).map((button) => button.textContent);

  beforeEach(() => {
    draftState.role = "host";
    draftState.transport = "native";
    draftState.seatIndex = 0;
    draftState.sideboardPrompt = null;
    draftState.paused = false;
    draftState.nativeReadings = null;
    draftState.replaceSeatWithBot.mockClear();
    draftState.overrideMatchResult.mockClear();
    draftState.advanceRound.mockClear();
    draftState.requestPause.mockClear();
    draftState.requestResume.mockClear();
  });

  afterEach(() => {
    cleanup();
    Object.assign(draftState, base);
  });

  it("offers a native host only the controls its server serves", () => {
    // The top row: Pause/Resume on a FIFO workspace alone, never End Draft.
    draftState.phase = "drafting";
    draftState.view = nativeView({ flow: "FifoAsync" });
    const endDraftAction = makeEndDraftAction();
    const { result, rerender } = renderHook(
      ({ enabled }) => useHostDraftTopActions({ enabled, endDraftAction }),
      { initialProps: { enabled: true } },
    );
    expect(result.current.map(({ id, label }) => ({ id, label }))).toEqual([{ id: "pause-resume", label: "Pause Draft" }]);
    result.current[0]!.onClick();
    expect(draftState.requestPause).toHaveBeenCalledOnce();
    draftState.paused = true;
    rerender({ enabled: true });
    expect(result.current.map(({ id, label }) => ({ id, label }))).toEqual([{ id: "pause-resume", label: "Resume Draft" }]);
    draftState.view = nativeView();
    rerender({ enabled: true });
    expect(result.current).toEqual([]);
    draftState.view = nativeView({ flow: "FifoAsync" });
    draftState.phase = "deckbuilding";
    rerender({ enabled: true });
    expect(result.current).toEqual([]);
    draftState.paused = false;

    // Floating over the drafting workspace: the seat list behind the disclosure.
    show("drafting", nativeView({ flow: "FifoAsync" }), offers([1, 3]));
    expect(disclosure()).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);
    fireEvent.click(disclosure());
    expect(disclosure()).toHaveAttribute("aria-expanded", "true");
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Seat 4 with Bot"]);
    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 4 with Bot" }));
    expect(draftState.replaceSeatWithBot).toHaveBeenCalledWith(3);
    // A press leaves the list open.
    expect(replaceButtons()).toHaveLength(2);

    // Deckbuilding: the same disclosure, then the seat's replacement.
    show("deckbuilding", nativeView(), offers([1, 3]));
    expect(replaceButtons()).toEqual([]);
    fireEvent.click(disclosure());
    fireEvent.click(screen.getByRole("button", { name: "Replace Alice with Bot" }));
    expect(draftState.replaceSeatWithBot).toHaveBeenLastCalledWith(1);

    // The compact mount: one 44 px button, collapsed, then the list.
    show("drafting", nativeView({ flow: "FifoAsync" }), offers([1, 3]), "compact");
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(disclosure()).toHaveAttribute("aria-expanded", "false");
    expect(disclosure().className).toContain("h-11 w-11");
    fireEvent.click(disclosure());
    expect(disclosure()).toHaveAttribute("aria-expanded", "true");
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Seat 4 with Bot"]);

    // With no offered seat, the compact mount renders nothing; one offered seat brings it back.
    const allBots = show("drafting", nativeView({ seats: [HOST, bot(1), bot(2)] }), offers([]), "compact");
    expect(allBots.container).toBeEmptyDOMElement();
    show("drafting", nativeView({ seats: [HOST, bot(1), seat(2, "Cara")] }), offers([2]), "compact");
    expect(disclosure()).toBeInTheDocument();

    // Between matches on a Competitive pod: the list open with no disclosure,
    // and the override only for the pairing the server offers.
    const seats = [HOST, ALICE, bot(2), seat(3, "Bob")];
    show("matchInProgress", nativeView({ seats }), offers([1, 3], [{ match_id: "m2", winner_seats: [2, 3] }]), undefined, [
      pairing("m1", HOST, ALICE, "Complete"),
      pairing("m2", seats[2]!, seats[3]!),
    ]);
    expect(screen.queryByRole("button", { name: "Host Controls" })).toBeNull();
    expect(screen.getByText("Host Controls")).toBeInTheDocument();
    expect(screen.queryByText("Kick + Replace")).toBeNull();
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Bob with Bot"]);
    expect(screen.getByText("Override Result")).toBeInTheDocument();
    expect(screen.queryByText(/^m1 - /)).toBeNull();
    expect(screen.getByText("m2 - Pending")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Bob" }));
    expect(draftState.overrideMatchResult).toHaveBeenCalledWith("m2", 3);
    expect(screen.queryByRole("button", { name: "Start Next Round" })).toBeNull();

    // Casual: every offered pairing's override, and Advance Round once the server offers it.
    const casualResults: OverrideOffer[] = [
      { match_id: "m1", winner_seats: [0, 1, null] },
      { match_id: "m2", winner_seats: [2, 3, null] },
    ];
    show("matchInProgress", nativeView({ seats, podPolicy: "Casual" }), offers([1, 3], casualResults), undefined, [
      pairing("m1", HOST, ALICE),
      pairing("m2", seats[2]!, seats[3]!),
    ]);
    expect(screen.getByText("m1 - Pending")).toBeInTheDocument();
    expect(screen.getByText("m2 - Pending")).toBeInTheDocument();
    show("roundComplete", nativeView({ seats, podPolicy: "Casual" }), offers([1, 3], casualResults, 2), undefined, [
      pairing("m1", HOST, ALICE, "Complete"),
      pairing("m2", seats[2]!, seats[3]!, "Complete"),
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Start Next Round" }));
    expect(draftState.advanceRound).toHaveBeenCalledOnce();

    // Pairing: the list.
    show("pairing", nativeView({ seats }), offers([1, 3]));
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Bob with Bot"]);

    // Complete, where the server offers nothing, and the lobby, whose seat
    // cards carry its offers: nothing here.
    expect(show("complete", nativeView({ seats }), offers([])).container).toBeEmptyDOMElement();
    expect(show("lobby", nativeView({ seats }), offers([1, 3])).container).toBeEmptyDOMElement();
  });

  it("collapses the native disclosure again after a phase or placement change", () => {
    const view = nativeView({ flow: "FifoAsync" });
    const { rerender } = show("drafting", view, offers([1, 3]));
    fireEvent.click(disclosure());
    // Reach: the list opened while drafting.
    expect(disclosure()).toHaveAttribute("aria-expanded", "true");
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Seat 4 with Bot"]);

    // The pod moves on to deck building: the panel comes back collapsed.
    draftState.phase = "deckbuilding";
    rerender(<HostControls draftTopActions={[]} endDraftAction={defaultEndDraftAction} />);
    expect(disclosure()).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);

    // Opened again, then the layout narrows to the compact mount: collapsed there too.
    fireEvent.click(disclosure());
    expect(disclosure()).toHaveAttribute("aria-expanded", "true");
    rerender(<HostControls draftTopActions={[]} endDraftAction={defaultEndDraftAction} placement="compact" />);
    expect(disclosure()).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);
  });

  it("keeps keyboard focus on the compact disclosure as it opens and closes", () => {
    show("drafting", nativeView({ flow: "FifoAsync" }), offers([1, 3]), "compact");
    const collapsed = disclosure();
    collapsed.focus();
    expect(document.activeElement).toBe(collapsed);

    fireEvent.click(collapsed);
    const heading = disclosure();
    // Reach: the press swapped the collapsed button for the open panel's heading.
    expect(heading).not.toBe(collapsed);
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Seat 4 with Bot"]);
    expect(document.activeElement).toBe(heading);
    expect(document.activeElement).toHaveAttribute("aria-expanded", "true");

    fireEvent.click(heading);
    const collapsedAgain = disclosure();
    expect(collapsedAgain).not.toBe(heading);
    expect(replaceButtons()).toEqual([]);
    expect(document.activeElement).toBe(collapsedAgain);
    expect(document.activeElement).toHaveAttribute("aria-expanded", "false");
  });

  it("keeps keyboard focus on the floating disclosure, the same element open and closed", () => {
    show("drafting", nativeView({ flow: "FifoAsync" }), offers([1, 3]));
    const heading = disclosure();
    heading.focus();

    fireEvent.click(heading);
    expect(disclosure()).toBe(heading);
    expect(heading).toHaveAttribute("aria-expanded", "true");
    expect(document.activeElement).toBe(heading);

    fireEvent.click(heading);
    expect(heading).toHaveAttribute("aria-expanded", "false");
    expect(document.activeElement).toBe(heading);
  });

  it("leaves focus where it was when the native panel mounts", () => {
    draftState.phase = "drafting";
    draftState.view = nativeView({ flow: "FifoAsync" });
    draftState.nativeReadings = offers([1, 3]);
    for (const placement of ["floating", "compact"] as const) {
      cleanup();
      const { rerender } = render(<button type="button">Elsewhere</button>);
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      elsewhere.focus();
      rerender(
        <>
          <button type="button">Elsewhere</button>
          <HostControls draftTopActions={[]} endDraftAction={defaultEndDraftAction} placement={placement} />
        </>,
      );
      // Reach: the panel mounted, with its disclosure.
      expect(disclosure()).toHaveAttribute("aria-expanded", "false");
      expect(screen.getByRole("button", { name: "Elsewhere" })).toBe(elsewhere);
      expect(document.activeElement).toBe(elsewhere);
    }
  });

  it("names the pressed seat when two seats share a name", () => {
    show("pairing", nativeView({ seats: [HOST, ALICE, bot(2), seat(3, "Alice")] }), offers([1, 3]));
    const alices = screen.getAllByRole("button", { name: "Replace Alice with Bot" });
    expect(alices).toHaveLength(2);
    fireEvent.click(alices[1]!);
    expect(draftState.replaceSeatWithBot).toHaveBeenCalledWith(3);
  });

  it("offers a native host neither Kick nor End Draft, and a native guest nothing", () => {
    const view = nativeView({ seats: [HOST, ALICE, seat(2, "Bob")] });
    for (const phase of ["drafting", "deckbuilding", "pairing", "matchInProgress", "roundComplete"]) {
      show(phase, view, offers([1, 2]));
      // Reach: the panel rendered in each phase.
      expect(screen.getByText("Host Controls")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
      expect(screen.queryByText("Kick + Replace")).toBeNull();
      expect(screen.queryByRole("button", { name: "Replace Host with Bot" })).toBeNull();
    }
    draftState.role = "guest";
    expect(show("matchInProgress", view, offers([1, 2])).container).toBeEmptyDOMElement();
  });

  it("offers Replace with Bot for exactly the seats the server publishes, on every screen after the lobby", () => {
    // Alice's game still runs, so the server does not offer her seat; the
    // host's own seat and the bot seat are offered here only to prove the
    // panel renders what is published rather than a rule of its own.
    const seats = [HOST, ALICE, bot(2), seat(3, "Bob"), seat(4, "Cara")];
    const published = offers([0, 2, 3]);
    const expected = ["Replace Host with Bot", "Replace Seat 3 with Bot", "Replace Bob with Bot"];

    show("drafting", nativeView({ seats }), published);
    expect(screen.getByText("Host Controls")).toBeInTheDocument();
    fireEvent.click(disclosure());
    expect(replaceButtons()).toEqual(expected);
    fireEvent.click(screen.getByRole("button", { name: "Replace Host with Bot" }));
    expect(draftState.replaceSeatWithBot).toHaveBeenLastCalledWith(0);

    show("deckbuilding", nativeView({ seats }), published, "compact");
    fireEvent.click(disclosure());
    expect(screen.getByText("Host Controls")).toBeInTheDocument();
    expect(replaceButtons()).toEqual(expected);
    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 3 with Bot" }));
    expect(draftState.replaceSeatWithBot).toHaveBeenLastCalledWith(2);

    for (const phase of ["pairing", "matchInProgress", "roundComplete"]) {
      show(phase, nativeView({ seats }), published);
      expect(screen.getByText("Host Controls")).toBeInTheDocument();
      expect(replaceButtons()).toEqual(expected);
      fireEvent.click(screen.getByRole("button", { name: "Replace Bob with Bot" }));
      expect(draftState.replaceSeatWithBot).toHaveBeenLastCalledWith(3);
    }
  });

  it("offers the override for exactly the pairings the server publishes", () => {
    const seats = [HOST, ALICE, seat(2, "Bob"), seat(3, "Cara")];
    const past = { ...pairing("m0", HOST, seats[2]!, "Complete"), round: 0 };
    const pairings = [past, pairing("m1", HOST, ALICE), pairing("m2", seats[2]!, seats[3]!)];

    show("matchInProgress", nativeView({ seats, podPolicy: "Casual" }), offers([], [
      { match_id: "m1", winner_seats: [0, 1, null] },
      { match_id: "m2", winner_seats: [2, 3, null] },
    ]), undefined, pairings);
    expect(screen.getByText("Override Result")).toBeInTheDocument();
    expect(screen.getByText("m1 - Pending")).toBeInTheDocument();
    expect(screen.getByText("m2 - Pending")).toBeInTheDocument();
    expect(screen.queryByText(/^m0 - /)).toBeNull();

    // A Competitive pod: only the pairing the offers name, whatever the pod policy.
    show("matchInProgress", nativeView({ seats }), offers([], [{ match_id: "m1", winner_seats: [0, 1] }]), undefined, pairings);
    expect(screen.getByText("Override Result")).toBeInTheDocument();
    expect(screen.getByText("m1 - Pending")).toBeInTheDocument();
    expect(screen.queryByText(/^m0 - /)).toBeNull();
    expect(screen.queryByText(/^m2 - /)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Alice" }));
    expect(draftState.overrideMatchResult).toHaveBeenCalledWith("m1", 1);
  });

  it("offers each published pairing exactly its published results", () => {
    const seats = [HOST, ALICE, seat(2, "Bob"), seat(3, "Cara"), seat(4, "Dan"), seat(5, "Eve")];
    const pairings = [
      pairing("m1", HOST, ALICE),
      pairing("m2", seats[2]!, seats[3]!),
      pairing("m3", seats[4]!, seats[5]!),
    ];
    show("matchInProgress", nativeView({ seats }), offers([], [
      { match_id: "m1", winner_seats: [0, 1, null] },
      { match_id: "m2", winner_seats: [2, 3] },
    ]), undefined, pairings);

    // Reach: the result list rendered.
    expect(screen.getByText("Override Result")).toBeInTheDocument();
    expect(buttonNames(pairingRow("m1 - Pending"))).toEqual(["Host", "Alice", "Draw"]);
    expect(buttonNames(pairingRow("m2 - Pending"))).toEqual(["Bob", "Cara"]);
    expect(screen.getAllByRole("button", { name: "Draw" })).toHaveLength(1);
    // The pairing the server does not offer has no row.
    expect(screen.queryByText(/^m3 - /)).toBeNull();
    expect(screen.queryByRole("button", { name: "Dan" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Draw" }));
    expect(draftState.overrideMatchResult).toHaveBeenLastCalledWith("m1", null);
    fireEvent.click(screen.getByRole("button", { name: "Cara" }));
    expect(draftState.overrideMatchResult).toHaveBeenLastCalledWith("m2", 3);
  });

  it("offers Advance Round exactly where the server's offers carry it", () => {
    const seats = [HOST, ALICE, seat(2, "Bob")];
    for (const podPolicy of ["Casual", "Competitive"] as const) {
      for (const phase of ["roundComplete", "matchInProgress"]) {
        for (const advance of [2, undefined]) {
          show(phase, nativeView({ seats, podPolicy }), offers([1], [], advance));
          // Reach: the panel rendered the offered replacement.
          expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
          const advanceButtons = screen.queryAllByRole("button", { name: "Start Next Round" });
          expect(advanceButtons).toHaveLength(advance === undefined ? 0 : 1);
        }
      }
    }
    // Without readings there is no Advance, and no panel at all.
    expect(show("roundComplete", nativeView({ seats, podPolicy: "Casual" }), null).container).toBeEmptyDOMElement();
    expect(show("roundComplete", nativeView({ seats, podPolicy: "Casual" }), START_ONLY).container).toBeEmptyDOMElement();

    show("roundComplete", nativeView({ seats }), offers([], [], 2));
    fireEvent.click(screen.getByRole("button", { name: "Start Next Round" }));
    expect(draftState.advanceRound).toHaveBeenCalledOnce();
  });

  it("keeps a 44 px target on every native host control", () => {
    const touchTarget = (control: HTMLElement) => {
      expect(control).toHaveClass("min-w-11");
      expect(control.classList.contains("!min-h-11") || control.classList.contains("min-h-11")).toBe(true);
    };

    // The compact mount over drafting, opened.
    show("drafting", nativeView({ flow: "FifoAsync" }), offers([1, 3]), "compact");
    expect(disclosure().className).toContain("h-11 w-11");
    fireEvent.click(disclosure());
    // Reach: the list opened.
    expect(disclosure()).toHaveAttribute("aria-expanded", "true");
    touchTarget(disclosure());
    const rows = screen.getAllByRole("button", { name: /^Replace / });
    expect(rows).toHaveLength(2);
    rows.forEach(touchTarget);

    // The floating panel between matches: each result choice and the draw.
    const seats = [HOST, ALICE, seat(2, "Bob"), seat(3, "Cara")];
    show("matchInProgress", nativeView({ seats }), offers([1], [
      { match_id: "m1", winner_seats: [0, 1, null] },
      { match_id: "m2", winner_seats: [2, 3] },
    ]), undefined, [pairing("m1", HOST, ALICE), pairing("m2", seats[2]!, seats[3]!)]);
    const choices = ["Host", "Alice", "Draw", "Bob", "Cara", "Replace Alice with Bot"]
      .map((name) => screen.getByRole("button", { name }));
    choices.forEach(touchTarget);
  });

  it("leaves the lobby's offers to its seat cards", () => {
    expect(show("lobby", nativeView(), offers([1, 3])).container).toBeEmptyDOMElement();
    // The same offers after the lobby render the panel.
    show("pairing", nativeView(), offers([1, 3]));
    expect(screen.getByText("Host Controls")).toBeInTheDocument();
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Seat 4 with Bot"]);
  });

  it("offers nothing without the host's offers", () => {
    expect(show("pairing", nativeView(), null).container).toBeEmptyDOMElement();
    expect(show("pairing", nativeView(), START_ONLY).container).toBeEmptyDOMElement();
    // The same screen with offers renders the panel.
    show("pairing", nativeView(), offers([1]));
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
  });

  it("renders a native guest no panel, whatever its readings hold", () => {
    const published = offers([1, 3], [{ match_id: "m1", winner_seats: [0, 1] }]);
    draftState.role = "guest";
    expect(show("pairing", nativeView(), published).container).toBeEmptyDOMElement();
    draftState.role = "host";
    show("pairing", nativeView(), published);
    expect(screen.getByText("Host Controls")).toBeInTheDocument();
  });

  it("keeps a P2P host's Kick, End Draft and own-seat replacement", () => {
    draftState.transport = "p2p";
    const view = nativeView({ seats: [HOST, ALICE], podPolicy: "Casual" });
    show("matchInProgress", view, null, "compact", [pairing("m1", HOST, ALICE)]);
    expect(screen.getByText("Kick + Replace")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Replace Host with Bot" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "End Draft" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Host Controls" })).toBeNull();
    // A P2P host's result choices and seat rows keep their own sizes.
    const p2pChoice = within(pairingRow("m1 - Pending")).getByRole("button", { name: "Host" });
    expect(p2pChoice).toHaveClass("min-h-8");
    expect(p2pChoice).not.toHaveClass("!min-h-11");
    expect(p2pChoice).not.toHaveClass("min-w-11");
    expect(screen.getByRole("button", { name: "Replace Host with Bot" })).not.toHaveClass("!min-h-11");

    draftState.phase = "drafting";
    draftState.view = view;
    const endDraftAction = makeEndDraftAction();
    const { result, rerender } = renderHook(() => useHostDraftTopActions({ enabled: true, endDraftAction }));
    expect(result.current.map(({ id }) => id)).toEqual(["pause-resume", "end-draft"]);
    draftState.phase = "deckbuilding";
    rerender();
    expect(result.current.map(({ id }) => id)).toEqual(["end-draft"]);
  });
});

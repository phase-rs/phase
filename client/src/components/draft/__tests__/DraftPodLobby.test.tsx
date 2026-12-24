import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftPlayerView, PackDistribution, SeatPublicView } from "../../../adapter/draft-adapter";
import type { NativeDraftReadings, StartAdmission } from "../../../adapter/server-draft-adapter";
import { useConnectivityStore } from "../../../stores/connectivityStore";
import { DRAFT_OFFLINE_ERROR, DRAFT_START_SEATS_UNFILLED, type DraftTransport } from "../../../stores/multiplayerDraftStore";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
  startDraft: vi.fn(async () => {}),
  toggleBotFill: vi.fn(),
  kickPlayer: vi.fn(),
  replaceSeatWithBot: vi.fn(),
  leave: vi.fn(async () => {}),
  copyText: vi.fn(),
  multiplayerState: {
    role: "host",
    seats: [
      {
        seat_index: 0,
        display_name: "Host",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "NotDrafting",
      },
    ],
    joined: 1,
    total: 4,
    roomCode: "ABCDE",
    seatIndex: 0,
    error: null as string | null,
    transport: "p2p" as DraftTransport | null,
    view: null as DraftPlayerView | null,
    nativeReadings: null as NativeDraftReadings | null,
  },
  podState: {
    botFillEnabled: true,
    // The engine-published seat counts the lobby's Start gate reads. The base
    // Premier procedure allows every normal pod size from two through eight.
    allowedPodSizes: [2, 3, 4, 5, 6, 7, 8] as number[] | null,
    // The engine-published distribution. The Start gate reads it to decide
    // whether bot fill can pad the pod at all; `null` until the procedure loads.
    packDistribution: "PickAndPass" as PackDistribution | null,
    config: {
      setCode: "dft",
      setName: "Draft Set",
      kind: "Premier",
      podSize: 4,
    },
  },
}));

type MultiplayerMockState = typeof mocks.multiplayerState & {
  kickPlayer: typeof mocks.kickPlayer;
  replaceSeatWithBot: typeof mocks.replaceSeatWithBot;
  leave: typeof mocks.leave;
  startDraft: typeof mocks.startDraft;
};

type PodMockState = typeof mocks.podState & {
  toggleBotFill: typeof mocks.toggleBotFill;
  startDraft: () => Promise<void>;
};

vi.mock("../../../stores/multiplayerDraftStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../stores/multiplayerDraftStore")>();
  const state = (): MultiplayerMockState => ({
      ...mocks.multiplayerState,
      kickPlayer: mocks.kickPlayer,
      replaceSeatWithBot: mocks.replaceSeatWithBot,
      leave: mocks.leave,
      startDraft: mocks.startDraft,
    });
  return {
    ...actual,
    useMultiplayerDraftStore: Object.assign(
      (selector: (current: MultiplayerMockState) => unknown) => selector(state()),
      { getState: state },
    ),
  };
});

// Only the hook is stubbed. `draftKindLabels` — the single authority for rendering
// a `DraftKind` as prose — lives in the leaf module `components/draft/draftKind`
// and is not mocked: a stub would be a second copy of the map and could not catch
// it drifting.
vi.mock("../../../stores/draftPodStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../stores/draftPodStore")>();
  return {
    ...actual,
    useDraftPodStore: (selector: (state: PodMockState) => unknown) =>
      selector({
      ...mocks.podState,
      toggleBotFill: mocks.toggleBotFill,
      startDraft: actual.useDraftPodStore.getState().startDraft,
      }),
  };
});
vi.mock("../../../services/copyText", () => ({ copyText: mocks.copyText }));

import { DraftPodLobby } from "../DraftPodLobby";

describe("DraftPodLobby", () => {
  beforeEach(() => {
    mocks.startDraft.mockReset();
    mocks.startDraft.mockResolvedValue(undefined);
    mocks.toggleBotFill.mockClear();
    mocks.kickPlayer.mockClear();
    mocks.replaceSeatWithBot.mockClear();
    mocks.leave.mockReset();
    mocks.leave.mockResolvedValue(undefined);
    mocks.copyText.mockClear();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  // A P2P cube refused at Start: the store keeps the engine's words as the
  // lobby's error, and the lobby shows them, count and limit included.
  it("shows a P2P cube's refused start in the engine's words", () => {
    const message = "Failed to resolve addable cards: too many custom addable cards: 1001 (at most 1000)";
    mocks.multiplayerState.error = message;
    try {
      render(<DraftPodLobby onLeave={vi.fn()} />);
      expect(screen.getByText(message)).toBeInTheDocument();
      // The host may fix the cube and press Start again.
      expect(screen.getByRole("button", { name: "Start Draft" })).toBeEnabled();
    } finally {
      mocks.multiplayerState.error = null;
    }
  });

  it("shows the host in the first seat and allows starting with bot fill", () => {
    render(<DraftPodLobby onLeave={vi.fn()} />);

    expect(screen.getByText("Host")).toBeInTheDocument();
    expect(screen.getByText("HOST")).toBeInTheDocument();
    expect(screen.getByText("1 / 4 seats filled")).toBeInTheDocument();

    const startButton = screen.getByRole("button", { name: "Start Draft" });
    expect(startButton).toBeEnabled();

    fireEvent.click(startButton);

    expect(mocks.startDraft).toHaveBeenCalledTimes(1);
  });

  it("does not reach the lower start seam when connectivity flips before an online-rendered Start click", async () => {
    render(<DraftPodLobby onLeave={vi.fn()} />);
    const startButton = screen.getByRole("button", { name: "Start Draft" });
    expect(startButton).toBeEnabled();

    // The browser can deliver the click already queued from the online render
    // after connectivity changes but before React paints the disabled control.
    // This calls the REAL draft-pod public action, whose only lower seam is the
    // mocked multiplayer start below.
    useConnectivityStore.setState({ forcedOffline: true });
    expect(startButton).toBeEnabled();
    fireEvent.click(startButton);

    await vi.waitFor(() => expect(mocks.startDraft).not.toHaveBeenCalled());
  });

  it("names the draft kind in prose rather than as a raw enum", () => {
    mocks.podState.config.kind = "CommanderDraft";
    render(<DraftPodLobby onLeave={vi.fn()} />);

    // Reach guard: the header rendered, so the string below is a real reading.
    expect(screen.getByText("Draft Pod Lobby")).toBeInTheDocument();
    // REVERT-FAILING: BASE interpolates `config.kind` directly, producing
    // "CommanderDraft Draft" once Commander Draft is selectable.
    expect(screen.getByText(/Commander Draft/)).toBeInTheDocument();
    expect(screen.queryByText(/CommanderDraft/)).toBeNull();
  });

  it("still names the pre-existing kinds from the same map", () => {
    mocks.podState.config.kind = "Premier";
    render(<DraftPodLobby onLeave={vi.fn()} />);

    expect(screen.getByText(/Premier Draft/)).toBeInTheDocument();
  });

  it.each([
    ["forced offline", { forcedOffline: true, browserOnline: true }],
    ["browser offline", { forcedOffline: false, browserOnline: false }],
  ])("disables only Start and preserves host lobby controls while %s", (_label, connectivity) => {
    const originalSeats = mocks.multiplayerState.seats;
    const originalError = mocks.multiplayerState.error;
    mocks.multiplayerState.seats = [
      ...originalSeats,
      {
        seat_index: 1,
        display_name: "Guest",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "NotDrafting",
      },
    ];
    mocks.multiplayerState.error = DRAFT_OFFLINE_ERROR;
    useConnectivityStore.setState(connectivity);
    const onLeave = vi.fn();
    render(<DraftPodLobby onLeave={onLeave} />);

    expect(screen.getByText("Reconnect or turn off Offline Mode to host, join, start, or watch a multiplayer draft.")).toBeInTheDocument();
    expect(screen.getByText("Starting a multiplayer draft is unavailable while offline. Reconnect or turn off Offline Mode to continue.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Kick" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Fill empty seats with bots" }));
    fireEvent.click(screen.getByRole("button", { name: /ABCDE/ }));
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));

    expect(mocks.kickPlayer).toHaveBeenCalledWith(1);
    expect(mocks.toggleBotFill).toHaveBeenCalledTimes(1);
    expect(mocks.copyText).toHaveBeenCalledWith("ABCDE");
    // The Leave is the page's exit, which leaves the session once: the lobby
    // makes no leave of its own.
    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(mocks.leave).not.toHaveBeenCalled();
    mocks.multiplayerState.seats = originalSeats;
    mocks.multiplayerState.error = originalError;
  });
  /**
   * `canStart` reads the complete engine-published allowed-size set from the
   * store. No kind-blind floor or fallback is reconstructed in the UI.
   */
  describe("the Start gate reads the engine-published allowed seat counts", () => {
    const baseSeats = mocks.multiplayerState.seats;
    const baseJoined = mocks.multiplayerState.joined;
    const baseBotFill = mocks.podState.botFillEnabled;
    const baseAllowedPodSizes = mocks.podState.allowedPodSizes;
    const baseDistribution = mocks.podState.packDistribution;

    /** `filled` occupied seats out of four. `DraftPodLobby` counts a seat as
     *  filled by its `display_name`, so the empties carry none. */
    function seatsFilled(filled: number) {
      return Array.from({ length: 4 }, (_, i) => ({
        seat_index: i,
        display_name: i < filled ? `P${i}` : "",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "NotDrafting",
      }));
    }

    function startButton() {
      return screen.getByRole("button", { name: "Start Draft" });
    }

    beforeEach(() => {
      mocks.multiplayerState.seats = seatsFilled(2);
      mocks.multiplayerState.joined = 2;
      mocks.podState.botFillEnabled = false;
    });

    afterEach(() => {
      mocks.multiplayerState.seats = baseSeats;
      mocks.multiplayerState.joined = baseJoined;
      mocks.podState.botFillEnabled = baseBotFill;
      mocks.podState.allowedPodSizes = baseAllowedPodSizes;
      mocks.podState.packDistribution = baseDistribution;
    });

    it("disables Start when two seats are outside Commander Draft's allowed set", () => {
      mocks.podState.allowedPodSizes = [3, 4, 5, 6, 7, 8];
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // Reach guard: the lobby really rendered these two seats, so the
      // disabled state below is a reading of THIS fixture.
      expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
      // REVERT-FAILING: a kind-blind two-seat fallback makes this enabled.
      expect(startButton()).toBeDisabled();
    });

    it("enables Start when two seats are in Premier's allowed set", () => {
      mocks.podState.allowedPodSizes = [2, 3, 4, 5, 6, 7, 8];
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // The paired positive reach-guard: without it the negative above is
      // satisfiable by a button that is never enabled at all.
      expect(startButton()).toBeEnabled();
    });

    it("lets bot-fill enable Start outside the current allowed set", () => {
      mocks.podState.allowedPodSizes = [3, 4, 5, 6, 7, 8];
      mocks.podState.botFillEnabled = true;
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // Multi-authority: bot-fill pads the pod to `procedure.pod_size`, which
      // is above every kind's floor, so its short-circuit is preserved.
      expect(startButton()).toBeEnabled();
    });

    /**
     * RE-AIMED (was: "does not let bot-fill enable Start for a shared-stack
     * pod, which seats no bots"). The engine refused a bot seat under
     * `PackDistribution::SharedStackPiles` when that row was written, so the
     * checkbox padded nothing there and Start had to stay gated in spite of it.
     * `resolve_shared_stack_bot_turns` now drives a seated Winston bot, so the
     * suppression is gone and what survives is the OTHER half of the gate: a
     * short pod whose host has NOT asked for bot fill still cannot start.
     *
     * REVERT-FAILING: drop the `botFillEnabled` conjunct from
     * `botFillPadsThePod` and this enables on a checkbox nobody ticked.
     */
    it("keeps Start gated for a short shared-stack pod when the host declines bot fill", () => {
      mocks.podState.allowedPodSizes = [3, 4, 5, 6, 7, 8];
      mocks.podState.botFillEnabled = false;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // Reach guard: the same two-seat fixture the PickAndPass case above
      // renders, so the difference is the distribution and nothing else.
      expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
      expect(startButton()).toBeDisabled();
    });

    /**
     * The new leg, and the one the feature turns over: with bot fill ON, the
     * SAME short shared-stack pod now starts, because the empty seats really do
     * receive bots. Without this leg the row above is satisfiable by a gate
     * that refuses every Winston pod forever — which is precisely what the
     * code did before this change.
     *
     * REVERT-FAILING: restore the `!isSharedStackDistribution(packDistribution)`
     * conjunct on `botFillPadsThePod` and this reds with a disabled Start.
     */
    it("lets bot-fill enable Start for a shared-stack pod, whose empty seats now take bots", () => {
      mocks.podState.allowedPodSizes = [3, 4, 5, 6, 7, 8];
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
      expect(startButton()).toBeEnabled();
    });

    /**
     * The paired positive: a shared-stack pod whose HUMANS already make a legal
     * seat count still starts. Without this, the assertion above is satisfiable
     * by a gate that refuses every Winston pod forever.
     */
    it("still starts a shared-stack pod once the humans reach an allowed seat count", () => {
      mocks.podState.allowedPodSizes = [2, 3, 4];
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(startButton()).toBeEnabled();
    });

    it("disables Start while the engine has not answered", () => {
      mocks.podState.allowedPodSizes = null;
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // Fail closed: no client-side fallback may reinstate a legal count.
      expect(startButton()).toBeDisabled();
    });

    /**
     * INVERTED (was: "does not label empty shared-stack seats as bots"). The
     * seat GRID still reads the same authority as the Start gate, and that
     * authority's answer for a shared-stack pod has changed: the empty seats
     * really are filled with bots now, so labelling them "Bot" is the honest
     * reading rather than a promise of a player who never arrives.
     *
     * REVERT-FAILING: restore the `!isSharedStackDistribution(packDistribution)`
     * conjunct on `botFillPadsThePod` and these two seats read "Waiting..."
     * while the engine seats bots in them.
     */
    it("labels empty shared-stack seats as bots, which is what they now become", () => {
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      // Reach guard: two of the four seats really are empty in this fixture.
      expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
      expect(screen.queryAllByText("Bot")).toHaveLength(2);
      expect(screen.queryAllByText("Waiting...")).toHaveLength(0);
    });

    /**
     * The paired negative for the row above, and the reason the label reads a
     * DERIVED value rather than the checkbox: with bot fill off, the same
     * shared-stack fixture's empty seats are still empty.
     */
    it("still labels empty shared-stack seats as waiting when the host declines bot fill", () => {
      mocks.podState.botFillEnabled = false;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.queryAllByText("Bot")).toHaveLength(0);
      expect(screen.queryAllByText("Waiting...")).toHaveLength(2);
    });

    /**
     * The paired positive, same fixture and same checkbox: a PickAndPass pod
     * does promise bots for its empty seats, because it really gets them.
     */
    it("still labels empty seats as bots where bot fill seats them", () => {
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = "PickAndPass";
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.queryAllByText("Bot")).toHaveLength(2);
    });

    /**
     * The distribution half of the same fail-closed rule. `botFillEnabled` may
     * not short-circuit the seat-count test before the engine has said whether
     * bot seats are legal for this kind at all.
     */
    it("disables Start while the engine has not published the distribution", () => {
      mocks.podState.allowedPodSizes = [3, 4, 5, 6, 7, 8];
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = null;
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(startButton()).toBeDisabled();
    });

    /**
     * INVERTED (was: "hides the bot-fill toggle for a pod whose procedure
     * refuses bot seats"). The toggle was hidden for a shared-stack pod because
     * the engine refused the seat it asked for, making it a control that
     * provably did nothing. The engine seats and drives that bot now, so
     * hiding the switch would withhold a capability the engine HAS — and this
     * row is the un-gating's only guard, which is why it is re-aimed rather
     * than deleted.
     *
     * Both halves asserted: the control is RENDERED, and it MOVES the value it
     * governs (`botFillPadsThePod`, read here through the seat labels the same
     * render publishes). A toggle that renders but no longer reaches the Start
     * gate or the grid would pass a bare "is in the document" assertion.
     *
     * REVERT-FAILING: restore `{!botFillIsRefusedByProcedure && (` around the
     * label and the query below finds nothing.
     */
    it("renders the bot-fill toggle for a shared-stack pod, and it moves the pod", () => {
      mocks.podState.botFillEnabled = true;
      mocks.podState.packDistribution = { SharedStackPiles: { pile_count: 3 } };
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.getByText("Fill empty seats with bots")).toBeInTheDocument();
      // It is the host's own control: clicking it reaches the store.
      fireEvent.click(screen.getByRole("checkbox"));
      expect(mocks.toggleBotFill).toHaveBeenCalledOnce();
      // And its value is live on this render path rather than inert: the two
      // empty seats read "Bot" precisely because the checkbox is ticked.
      expect(screen.queryAllByText("Bot")).toHaveLength(2);
    });

    /**
     * The pick-and-pass sibling of the row above. Both distributions render the
     * control, which is the whole claim now that no procedure refuses a bot
     * seat: kept as the regression guard that a per-kind gate does not creep
     * back in on the side it was originally written for.
     */
    it("keeps the bot-fill toggle for a pod whose procedure seats bots", () => {
      mocks.podState.packDistribution = "PickAndPass";
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.queryByText("Fill empty seats with bots")).toBeInTheDocument();
    });

    /**
     * The loading state, which is the one place the control and its EFFECT
     * still disagree on purpose: `botFillPadsThePod` fails closed while
     * `packDistribution` is null (Start stays gated — see the case above),
     * but the control itself stays on screen rather than vanishing and
     * reappearing as the procedure arrives.
     */
    it("keeps the bot-fill toggle while the engine has not published the distribution", () => {
      mocks.podState.packDistribution = null;
      render(<DraftPodLobby onLeave={vi.fn()} />);

      expect(screen.queryByText("Fill empty seats with bots")).toBeInTheDocument();
    });
  });
});

describe("DraftPodLobby on a native pod", () => {
  const baseState = { ...mocks.multiplayerState };
  const basePod = { ...mocks.podState, config: { ...mocks.podState.config } };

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

  /** A bot seat: core names a replaced seat "Seat N" and reports it connected. */
  function bot(seatIndex: number): SeatPublicView {
    return seat(seatIndex, `Seat ${seatIndex + 1}`, { is_bot: true, connected: true });
  }

  function lobbyView(seats: SeatPublicView[]): DraftPlayerView {
    return { status: "Lobby", seats } as DraftPlayerView;
  }

  /** The readings the server publishes beside a lobby view; offers only on the host's seat. */
  function readings(filled: number[], start: StartAdmission, replace?: number[]): NativeDraftReadings {
    return {
      start: { filled_seats: filled, start },
      ...(replace === undefined ? {} : { host_offers: { replace_seats: replace, override_matches: [] } }),
    };
  }

  function show(seats: SeatPublicView[] | null, published: NativeDraftReadings | null = null) {
    mocks.multiplayerState.view = seats === null ? null : lobbyView(seats);
    mocks.multiplayerState.nativeReadings = published;
    cleanup();
    render(<DraftPodLobby onLeave={vi.fn()} />);
  }

  const startButton = () => screen.getByRole("button", { name: "Start Draft" });
  const seatCards = () => screen.queryAllByText(/^Seat \d+$/).filter((node) => node.className.includes("text-white/40"));

  beforeEach(() => {
    Object.assign(mocks.multiplayerState, {
      role: "host",
      transport: "native",
      seatIndex: 0,
      error: null,
      // The lobby-event fields a native route never writes stay as the P2P
      // fixture left them: the native lobby must not read them.
      seats: baseState.seats,
      joined: 1,
      total: 4,
    });
    mocks.podState.botFillEnabled = true;
    mocks.podState.config.podSize = 8;
    mocks.startDraft.mockClear();
    mocks.replaceSeatWithBot.mockClear();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    Object.assign(mocks.multiplayerState, baseState);
    Object.assign(mocks.podState, basePod, { config: { ...basePod.config } });
  });

  it("shows a native pod's published seats and starts it only when every seat is filled", () => {
    // An open seat and a named seat that is not connected (a restored guest's
    // shape): neither is filled, though bot fill is on in the pod store.
    show(
      [seat(0, "Host"), seat(1, "Alice"), seat(2, ""), seat(3, "Bob", { connected: false })],
      readings([0, 1], "WaitsForSeats", [1, 2, 3]),
    );
    expect(seatCards()).toHaveLength(4);
    expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
    expect(startButton()).toBeDisabled();
    // The open seat waits, and nothing is labelled a bot before core publishes one.
    expect(screen.getByText("Waiting...")).toBeInTheDocument();
    expect(screen.queryAllByTitle("Bot")).toHaveLength(0);
    // No bot fill and no Kick on a native pod; Start is there to read.
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Kick" })).toBeNull();

    // Every seat the server offers is replaceable; the open seat goes by its number.
    expect(screen.queryByRole("button", { name: "Replace Host with Bot" })).toBeNull();
    expect(screen.getByRole("button", { name: "Replace Alice with Bot" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Replace Bob with Bot" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 3 with Bot" }));
    expect(mocks.replaceSeatWithBot).toHaveBeenCalledWith(2);

    // The open seat published as a bot, the departed seat still disconnected.
    show(
      [seat(0, "Host"), seat(1, "Alice"), bot(2), seat(3, "Bob", { connected: false })],
      readings([0, 1, 2], "WaitsForSeats", [1, 3]),
    );
    expect(screen.getByText("3 / 4 seats filled")).toBeInTheDocument();
    expect(startButton()).toBeDisabled();
    expect(screen.queryAllByTitle("Bot")).toHaveLength(1);
    // The bot seat carries core's name beside its number, and is not replaceable.
    expect(screen.getAllByText("Seat 3")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Replace Seat 3 with Bot" })).toBeNull();

    // Every seat filled: Start opens and reaches the pod store's start.
    show(
      [seat(0, "Host"), seat(1, "Alice"), bot(2), seat(3, "Bob")],
      readings([0, 1, 2, 3], "Admitted", [1, 3]),
    );
    expect(screen.getByText("4 / 4 seats filled")).toBeInTheDocument();
    expect(startButton()).toBeEnabled();
    fireEvent.click(startButton());
    expect(mocks.startDraft).toHaveBeenCalledTimes(1);
  });

  it("shows no seats and keeps Start closed before any view is admitted", () => {
    show(null);
    expect(screen.getByText("Draft Pod Lobby")).toBeInTheDocument();
    expect(seatCards()).toHaveLength(0);
    expect(screen.queryByText(/seats filled/)).toBeNull();
    expect(startButton()).toBeDisabled();
  });

  it("replaces the seat the host pressed when two seats share a name", () => {
    show(
      [seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara"), seat(3, "Alice")],
      readings([0, 1, 2, 3], "Admitted", [1, 2, 3]),
    );
    const alices = screen.getAllByRole("button", { name: "Replace Alice with Bot" });
    expect(alices).toHaveLength(2);
    fireEvent.click(alices[1]!);
    expect(mocks.replaceSeatWithBot).toHaveBeenCalledWith(3);
  });

  it("keeps a full native pod's Start closed while offline", () => {
    useConnectivityStore.setState({ forcedOffline: true });
    show([seat(0, "Host"), seat(1, "Alice")], readings([0, 1], "Admitted", [1]));
    expect(screen.getByText("2 / 2 seats filled")).toBeInTheDocument();
    expect(startButton()).toBeDisabled();

    // The same readings online open it: offline alone closed it.
    useConnectivityStore.setState({ forcedOffline: false });
    show([seat(0, "Host"), seat(1, "Alice")], readings([0, 1], "Admitted", [1]));
    expect(startButton()).toBeEnabled();
  });

  it("offers a native guest no host control", () => {
    mocks.multiplayerState.role = "guest";
    mocks.multiplayerState.seatIndex = 1;
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "")], readings([0, 1], "WaitsForSeats"));
    expect(screen.getByText("Waiting for host to start the draft...")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Leave" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Replace / })).toBeNull();
    expect(screen.queryByRole("button", { name: "Start Draft" })).toBeNull();
  });

  it("reads a refused native start as the seat count", () => {
    mocks.multiplayerState.error = DRAFT_START_SEATS_UNFILLED;
    show(
      [seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara"), seat(3, "Bob", { connected: false })],
      readings([0, 1, 2], "WaitsForSeats", [1, 2, 3]),
    );
    // The count line and the error box both read the published count.
    expect(screen.getAllByText("3 / 4 seats filled")).toHaveLength(2);
    expect(screen.queryByText(DRAFT_START_SEATS_UNFILLED)).toBeNull();
  });

  it("labels a seat a bot only once a view publishes it", () => {
    show([seat(0, "Host"), seat(1, ""), seat(2, "Cara")], readings([0, 2], "WaitsForSeats", [1, 2]));
    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 2 with Bot" }));
    expect(mocks.replaceSeatWithBot).toHaveBeenCalledWith(1);
    // Pressed, with no view since: no bot label.
    expect(screen.queryAllByTitle("Bot")).toHaveLength(0);
    expect(screen.getByText("Waiting...")).toBeInTheDocument();

    // A join claims the seat first, then the replacement's result shows it a bot.
    show([seat(0, "Host"), seat(1, "Dana"), seat(2, "Cara")], readings([0, 1, 2], "Admitted", [1, 2]));
    expect(screen.getByText("Dana")).toBeInTheDocument();
    expect(screen.queryAllByTitle("Bot")).toHaveLength(0);
    show([seat(0, "Host"), bot(1), seat(2, "Cara")], readings([0, 1, 2], "Admitted", [2]));
    expect(screen.queryAllByTitle("Bot")).toHaveLength(1);
    expect(screen.queryByText("Dana")).toBeNull();
  });

  it("opens Start from the published start readiness alone", () => {
    // Every seat reads filled, but the server says the pod still waits for seats.
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara")], readings([0, 1], "WaitsForSeats"));
    expect(startButton()).toBeDisabled();

    // A seat reads open, but the server admits a start.
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "")], readings([0, 1, 2], "Admitted"));
    expect(startButton()).toBeEnabled();
    fireEvent.click(startButton());
    expect(mocks.startDraft).toHaveBeenCalledTimes(1);

    // Past the lobby, and with no readings at all, Start stays closed.
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara")], readings([0, 1, 2], "PastLobby"));
    expect(startButton()).toBeDisabled();
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara")], null);
    expect(startButton()).toBeDisabled();
  });

  it("counts the seats the server publishes as filled", () => {
    const seats = [seat(0, "Host"), seat(1, "Alice"), seat(2, ""), seat(3, "Bob")];
    show(seats, readings([0, 2], "WaitsForSeats"));
    expect(seatCards()).toHaveLength(4);
    expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();

    show(seats, null);
    expect(seatCards()).toHaveLength(4);
    expect(screen.queryByText(/seats filled/)).toBeNull();
  });

  it("words a refused start from the published count, and never as its raw key", () => {
    const seats = [seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara"), seat(3, "Bob")];
    mocks.multiplayerState.error = "The server refused it";
    show(seats, readings([0, 1, 2], "WaitsForSeats"));
    // The error box renders with these readings.
    expect(screen.getByText("The server refused it")).toBeInTheDocument();

    mocks.multiplayerState.error = DRAFT_START_SEATS_UNFILLED;
    show(seats, readings([0, 1, 2], "WaitsForSeats"));
    expect(screen.getAllByText("3 / 4 seats filled")).toHaveLength(2);

    show(seats, null);
    expect(screen.queryByText(/seats filled/)).toBeNull();
    expect(screen.queryByText(DRAFT_START_SEATS_UNFILLED)).toBeNull();
  });

  it("offers Replace with Bot for exactly the seats the server publishes", () => {
    const seats = [seat(0, "Host"), seat(1, "Alice"), seat(2, ""), seat(3, "Bob", { connected: false })];
    show(seats, readings([0, 1], "WaitsForSeats", [2]));
    expect(seatCards()).toHaveLength(4);
    expect(screen.getAllByRole("button", { name: /^Replace / }).map((button) => button.textContent))
      .toEqual(["Replace Seat 3 with Bot"]);
    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 3 with Bot" }));
    expect(mocks.replaceSeatWithBot).toHaveBeenCalledWith(2);

    show(seats, readings([0, 1], "WaitsForSeats", []));
    expect(seatCards()).toHaveLength(4);
    expect(screen.queryByRole("button", { name: /^Replace / })).toBeNull();

    show(seats, readings([0, 1], "WaitsForSeats"));
    expect(seatCards()).toHaveLength(4);
    expect(screen.queryByRole("button", { name: /^Replace / })).toBeNull();
  });

  it("renders a guest no host offer, whatever its readings hold", () => {
    mocks.multiplayerState.role = "guest";
    mocks.multiplayerState.seatIndex = 1;
    show([seat(0, "Host"), seat(1, "Alice"), seat(2, "Cara")], readings([0, 1, 2], "Admitted", [1, 2]));
    expect(screen.getByText("Waiting for host to start the draft...")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Replace / })).toBeNull();
    expect(screen.queryByRole("button", { name: "Start Draft" })).toBeNull();
  });

  it("keeps the P2P lobby's bot fill, Kick and seat-count gate", () => {
    mocks.multiplayerState.transport = "p2p";
    mocks.multiplayerState.seats = [
      seat(0, "Host"),
      seat(1, "Guest"),
    ];
    mocks.multiplayerState.joined = 2;
    mocks.multiplayerState.total = 4;
    // A view holding other seats: the P2P lobby does not read it.
    show([seat(0, "Zed"), seat(1, "Yan"), seat(2, "Xia"), seat(3, "Wen"), seat(4, "Vic"), seat(5, "Uma")]);
    expect(screen.queryByText("Zed")).toBeNull();
    expect(seatCards()).toHaveLength(4);
    expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Fill empty seats with bots" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Kick" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Replace / })).toBeNull();
    // Bot fill pads the pod, so Start opens with two empty seats; the empty
    // seats read as bots, as bot fill promises them.
    expect(startButton()).toBeEnabled();
    expect(screen.queryAllByText("Bot")).toHaveLength(2);
  });
});

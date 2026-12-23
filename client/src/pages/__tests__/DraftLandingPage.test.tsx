import "fake-indexeddb/auto";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { StrictMode } from "react";
import userEvent from "@testing-library/user-event";
import { clear as idbClear } from "idb-keyval";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ACTIVE_DRAFT_GUEST_KEY } from "../../constants/storage";
import type {
  ActiveDraftGuestMeta,
  ActiveDraftPodMeta,
  ActiveNativeDraftLoadResult,
} from "../../services/draftPersistence";
import type { ActiveQuickDraftMeta } from "../../services/quickDraftPersistence";
import { useConnectivityStore } from "../../stores/connectivityStore";

const mocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  loadActiveQuickDraft: vi.fn<() => ActiveQuickDraftMeta | null>(() => null),
  clearActiveQuickDraft: vi.fn(),
  loadResolvedActiveDraftPod: vi.fn(async (): Promise<ActiveDraftPodMeta | null> => null),
  loadActiveDraftGuest: vi.fn<() => ActiveDraftGuestMeta | null>(() => null),
  clearActiveDraftPod: vi.fn(),
  clearActiveDraftGuest: vi.fn(),
  loadGame: vi.fn(async () => null),
  inspectActiveNativeDraft: vi.fn((): ActiveNativeDraftLoadResult => ({ type: "absent" })),
  onActiveDraftPodChange: vi.fn((_listener: () => void) => () => {}),
}));

vi.mock("react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-router")>()),
  useNavigate: () => mocks.navigate,
}));

// `ScreenChrome` reaches `ChromeControls -> AccountControl`, which is unrelated
// to the tile grid under test.
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));

// The landing page renders a resume card off localStorage; pin both persistence
// reads so no ambient browser state decides what renders.
vi.mock("../../services/quickDraftPersistence", () => ({
  loadActiveQuickDraft: mocks.loadActiveQuickDraft,
  clearActiveQuickDraft: mocks.clearActiveQuickDraft,
}));
vi.mock("../../services/draftPersistence", () => ({
  loadResolvedActiveDraftPod: mocks.loadResolvedActiveDraftPod,
  loadActiveDraftGuest: mocks.loadActiveDraftGuest,
  clearActiveDraftPod: mocks.clearActiveDraftPod,
  clearActiveDraftGuest: mocks.clearActiveDraftGuest,
  inspectActiveNativeDraft: mocks.inspectActiveNativeDraft,
  onActiveDraftPodChange: mocks.onActiveDraftPodChange,
}));
vi.mock("../../services/gamePersistence", () => ({ loadGame: mocks.loadGame }));

// No store is mocked here, and none needs to be: `COMMANDER_DRAFT_ENTRY` and
// `draftKindLabels` come from the leaf module `components/draft/draftKind`, so this
// page value-imports no store at all. Its `lazy()` chunk therefore does not pull
// `multiplayerDraftStore -> draftPodHostAdapter -> p2p-draft-host -> network/
// connection` or the game loop. The slug and the labels asserted below are real.

import { DraftLandingPage } from "../DraftLandingPage";

function podMeta(overrides: Partial<ActiveDraftPodMeta> = {}): ActiveDraftPodMeta {
  return {
    id: "pod-1",
    roomCode: "ABCDE",
    kind: "CommanderDraft",
    podSize: 4,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    phase: "lobby",
    pickCount: 0,
    updatedAt: Date.now(),
    ...overrides,
  };
}

function quickDraftMeta(overrides: Partial<ActiveQuickDraftMeta> = {}): ActiveQuickDraftMeta {
  return {
    id: "quick-1",
    setCode: "otj",
    difficulty: 2,
    phase: "drafting",
    pickCount: 3,
    updatedAt: Date.now(),
    ...overrides,
  };
}

function guestPodMeta(overrides: Partial<ActiveDraftGuestMeta> = {}): ActiveDraftGuestMeta {
  return {
    roomCode: "ABCDE",
    displayName: "Guest",
    hostPeerId: "host-peer",
    timestamp: Date.now(),
    ...overrides,
  };
}

function renderPage() {
  return render(
    <MemoryRouter>
      <DraftLandingPage />
    </MemoryRouter>,
  );
}

function setConnectivity({ forcedOffline, browserOnline }: {
  forcedOffline?: boolean;
  browserOnline?: boolean;
}) {
  act(() => useConnectivityStore.setState((state) => ({
    forcedOffline: forcedOffline ?? state.forcedOffline,
    browserOnline: browserOnline ?? state.browserOnline,
  })));
}

describe("DraftLandingPage Commander Draft entry", () => {
  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  beforeEach(() => {
    mocks.navigate.mockClear();
    mocks.loadActiveQuickDraft.mockReturnValue(null);
    mocks.loadResolvedActiveDraftPod.mockResolvedValue(null);
    mocks.loadActiveDraftGuest.mockReturnValue(null);
    mocks.clearActiveQuickDraft.mockClear();
    mocks.clearActiveDraftPod.mockClear();
    mocks.clearActiveDraftGuest.mockClear();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("deep-links the Commander tile into pod setup", async () => {
    const user = userEvent.setup();
    renderPage();

    // Reach guard: the tile grid rendered, so an absent Commander tile below
    // would be a real absence rather than a failed render.
    expect(screen.getByRole("button", { name: /Pod Draft/ })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Commander Draft/ }));

    // REVERT-FAILING: at BASE there is no fifth tile at all, and the `?kind=`
    // slug is the contract `DraftPodPage`'s entry effect reads.
    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod?kind=commander");
  });

  it("deep-links the Winston tile into pod setup", async () => {
    const user = userEvent.setup();
    renderPage();

    // Reach guard: the tile grid rendered, so an absent Winston tile below would
    // be a real absence rather than a failed render.
    expect(screen.getByRole("button", { name: /Pod Draft/ })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Winston Draft/ }));

    // REVERT-FAILING: the slug is the contract `DraftPodPage`'s entry effect
    // reads; both sides spell it once, through `WINSTON_DRAFT_ENTRY`.
    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod?kind=winston");
  });

  it("leaves the existing Pod Draft route alone", async () => {
    const user = userEvent.setup();
    renderPage();

    await user.click(screen.getByRole("button", { name: /Pod Draft/ }));

    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod");
  });

  it("disables only new multiplayer draft entry while forced offline", async () => {
    const user = userEvent.setup();
    setConnectivity({ forcedOffline: true });
    renderPage();

    const quick = screen.getByRole("button", { name: /Quick Draft/ });
    const sealed = screen.getByRole("button", { name: /Sealed/ });
    const cube = screen.getByRole("button", { name: /Cube Draft/ });
    expect(quick).toBeEnabled();
    expect(sealed).toBeEnabled();
    expect(cube).toBeEnabled();
    expect(screen.getByRole("button", { name: /Pod Draft/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Commander Draft/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Winston Draft/ })).toBeDisabled();
    // One per multiplayer-entry tile: pod, Commander, Winston.
    expect(screen.getAllByText("Starting a multiplayer draft is unavailable while offline. Reconnect or turn off Offline Mode to continue.")).toHaveLength(3);

    await user.click(quick);
    await user.click(sealed);
    await user.click(cube);

    expect(mocks.navigate.mock.calls).toEqual([
      ["/draft/quick"],
      ["/draft/quick?mode=sealed"],
      ["/draft/quick?mode=cube"],
    ]);
  });

  it("also disables new multiplayer draft entry when the browser reports offline", () => {
    setConnectivity({ browserOnline: false });
    renderPage();

    expect(screen.getByRole("button", { name: /Pod Draft/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Commander Draft/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Winston Draft/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Quick Draft/ })).toBeEnabled();
  });

  it("keeps a persisted quick draft resumable while offline", async () => {
    const user = userEvent.setup();
    mocks.loadActiveQuickDraft.mockReturnValue(quickDraftMeta());
    setConnectivity({ forcedOffline: true });
    renderPage();

    const resume = screen.getByRole("button", { name: /Outlaws of Thunder Junction/ });
    expect(resume).toBeEnabled();
    await user.click(resume);

    expect(mocks.navigate).toHaveBeenCalledWith("/draft/quick?resume=1");
    expect(mocks.clearActiveQuickDraft).not.toHaveBeenCalled();
  });

  it("keeps a persisted hosted pod resumable while offline", async () => {
    const user = userEvent.setup();
    mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta());
    setConnectivity({ forcedOffline: true });
    renderPage();

    const resume = await screen.findByRole("button", { name: /Commander Pod/ });
    expect(resume).toBeEnabled();
    await user.click(resume);

    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod?entry=host", {
      state: { hostedPod: { id: "pod-1", roomCode: "ABCDE" } },
    });
    expect(mocks.clearActiveDraftPod).not.toHaveBeenCalled();
  });

  it("keeps a persisted guest pod reconnectable while offline", async () => {
    const user = userEvent.setup();
    mocks.loadActiveDraftGuest.mockReturnValue(guestPodMeta());
    setConnectivity({ forcedOffline: true });
    renderPage();

    const reconnect = screen.getByRole("button", { name: /Draft Pod.*Reconnect/ });
    expect(reconnect).toBeEnabled();
    await user.click(reconnect);

    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod?entry=guest");
    expect(mocks.clearActiveDraftGuest).not.toHaveBeenCalled();
  });

  it("labels a resumed Commander pod in prose, not as a raw enum", async () => {
    mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta({ kind: "CommanderDraft" }));
    renderPage();

    // REVERT-FAILING: `t("landing.podLabel", { kind: meta.kind })` renders
    // "CommanderDraft Pod" — the raw wire enum — for this exact fixture.
    expect(await screen.findByText("Commander Pod")).toBeInTheDocument();
    // Paired negative — non-vacuous because the positive above proves the card
    // rendered and this exact string is what BASE produces.
    expect(screen.queryByText("CommanderDraft Pod")).toBeNull();
  });

  it("still labels the pre-existing kinds from the same map", async () => {
    mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta({ kind: "Premier" }));
    renderPage();

    // Sibling guard: the label map did not become Commander-specific.
    expect(await screen.findByText("Premier Pod")).toBeInTheDocument();
  });

  describe("the hosted pod card's pick count", () => {
    // Every assertion reads the hosted pod's resume card itself, not the page
    // around it.
    const hostedPodCard = async () => within(await screen.findByRole("button", { name: /Commander Pod/ }));

    it.each(["drafting", "review"] as const)("shows a %s pod's pick count under the drafting label", async (phase) => {
      mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta({ phase, pickCount: 3 }));
      renderPage();

      const podCard = await hostedPodCard();
      // Reach guard: the card rendered, under the drafting label.
      expect(podCard.getByText("Drafting")).toBeInTheDocument();
      // REVERT-FAILING for `review`: the label read as drafting while the count
      // was gated on the `drafting` phase alone, so a Review hid it.
      expect(podCard.getByText("3 cards picked")).toBeInTheDocument();
    });

    it.each([
      ["lobby", "Lobby"],
      ["deckbuilding", "Deck Building"],
      ["pairing", "Pairing"],
      ["matchInProgress", "Match In Progress"],
      ["complete", "Complete"],
    ] as const)("shows no pick count for a %s pod", async (phase, label) => {
      mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta({ phase, pickCount: 3 }));
      renderPage();

      const podCard = await hostedPodCard();
      // Reach guard: the card rendered, under this phase's own label.
      expect(podCard.getByText(label)).toBeInTheDocument();
      // A nonzero count is saved, so its absence is the presentation's answer.
      expect(podCard.queryByText("3 cards picked")).toBeNull();
    });

    it("shows no pick count for a Review pod with no picks yet", async () => {
      mocks.loadResolvedActiveDraftPod.mockResolvedValue(podMeta({ phase: "review", pickCount: 0 }));
      renderPage();

      const podCard = await hostedPodCard();
      // Reach guard: the card rendered, under the drafting label.
      expect(podCard.getByText("Drafting")).toBeInTheDocument();
      expect(podCard.queryByText(/cards? picked/)).toBeNull();
    });
  });

  it("shows the hosted pod read by the mounted page when an earlier mount's read answers last", async () => {
    // Under StrictMode the page mounts, unmounts and mounts again, so two reads
    // are in flight; the first mount's read answers after the second's.
    const replies: Array<(pod: ActiveDraftPodMeta | null) => void> = [];
    const pending = () => new Promise<ActiveDraftPodMeta | null>((resolve) => { replies.push(resolve); });
    mocks.loadResolvedActiveDraftPod.mockImplementationOnce(pending).mockImplementationOnce(pending);
    render(
      <StrictMode>
        <MemoryRouter>
          <DraftLandingPage />
        </MemoryRouter>
      </StrictMode>,
    );
    // Reach guard: both mounts started their read.
    expect(replies).toHaveLength(2);

    await act(async () => replies[1](podMeta({ roomCode: "NEWER" })));
    const card = await screen.findByRole("button", { name: /Commander Pod/ });
    expect(within(card).getByText("Room NEWER")).toBeInTheDocument();
    await act(async () => replies[0](podMeta({ roomCode: "OLDER" })));

    expect(within(card).getByText("Room NEWER")).toBeInTheDocument();
    expect(screen.queryByText("Room OLDER")).toBeNull();
  });

  it("shows the newest read's pod when a read started by an announced change answers before the mount's read", async () => {
    const replies: Array<(pod: ActiveDraftPodMeta | null) => void> = [];
    const pending = () => new Promise<ActiveDraftPodMeta | null>((resolve) => { replies.push(resolve); });
    mocks.loadResolvedActiveDraftPod.mockImplementationOnce(pending).mockImplementationOnce(pending);
    const unsubscribe = vi.fn();
    mocks.onActiveDraftPodChange.mockImplementationOnce(() => unsubscribe);
    const { unmount } = renderPage();
    const announce = mocks.onActiveDraftPodChange.mock.calls.at(-1)?.[0];
    expect(announce).toBeTypeOf("function");
    act(() => announce!());
    // Reach guard: the mount's read and the announced read are both in flight.
    expect(replies).toHaveLength(2);

    await act(async () => replies[1](podMeta({ roomCode: "NEWER" })));
    const card = await screen.findByRole("button", { name: /Commander Pod/ });
    expect(within(card).getByText("Room NEWER")).toBeInTheDocument();
    await act(async () => replies[0](podMeta({ roomCode: "OLDER" })));

    expect(within(card).getByText("Room NEWER")).toBeInTheDocument();
    expect(screen.queryByText("Room OLDER")).toBeNull();
    unmount();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });
});

describe("DraftLandingPage server-hosted seat", () => {
  type Persistence = typeof import("../../services/draftPersistence");
  let persistence: Persistence;

  beforeEach(async () => {
    // The real reader over real storage, so the card reads the pointer a
    // committed native join leaves.
    persistence = await vi.importActual<Persistence>("../../services/draftPersistence");
    mocks.navigate.mockClear();
    mocks.inspectActiveNativeDraft.mockImplementation(() => persistence.inspectActiveNativeDraft());
    localStorage.clear();
    await idbClear(persistence.getDraftStore());
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    mocks.inspectActiveNativeDraft.mockReset();
    mocks.inspectActiveNativeDraft.mockReturnValue({ type: "absent" });
    localStorage.clear();
  });

  /** Stores the record and pointer a committed native join leaves, and returns the pointer's text. */
  async function storeNativeSeat(): Promise<string | null> {
    const pointer = await persistence.saveNativeDraftCapability({
      capabilityId: "cap-native",
      endpoint: "ws://native.example:9374/ws",
      draftCode: "NAT001",
      playerToken: "tok-guest",
      seatIndex: 3,
      participant: "guest",
    });
    await persistence.publishActiveNativeDraft(pointer);
    return localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY);
  }

  it.each([
    ["current", 0, "present"],
    ["lapsed", 5 * 60 * 60 * 1000, "lapsed"],
  ] as const)("offers a %s seat and reopens it through the native route, changing nothing", async (_label, age, reading) => {
    const stored = await storeNativeSeat();
    if (age > 0) {
      vi.useFakeTimers({ toFake: ["Date"] });
      vi.setSystemTime(Date.now() + age);
    }
    // Reach guard: the stored pointer reads as this leg's classification.
    expect(persistence.inspectActiveNativeDraft().type).toBe(reading);
    const user = userEvent.setup();
    renderPage();

    expect(screen.getByText("Server Draft in Progress")).toBeInTheDocument();
    expect(screen.getByText("Room NAT001")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Server-Hosted Pod/ }));

    expect(mocks.navigate).toHaveBeenCalledWith("/draft-pod?entry=native");
    expect(localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY)).toBe(stored);
  });

  it.each([
    ["no pointer", null],
    ["a malformed native pointer", JSON.stringify({ transport: "native", capabilityId: "" })],
    ["a player-hosted guest pointer", JSON.stringify({ roomCode: "ABCDE", displayName: "Guest", hostPeerId: "host-peer", timestamp: Date.now() })],
  ])("offers no server-hosted seat for %s, and changes nothing", (_label, raw) => {
    if (raw !== null) localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, raw);
    renderPage();

    // Reach guards: the reader ran and the page rendered its tiles.
    expect(mocks.inspectActiveNativeDraft).toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /Commander Draft/ })).toBeInTheDocument();
    expect(screen.queryByText("Server Draft in Progress")).toBeNull();
    expect(localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY)).toBe(raw);
  });
});

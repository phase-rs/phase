import { act, cleanup, render, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  watchDraft: vi.fn(async () => {}),
  leave: vi.fn(),
  /** When set, the page runs on the real store and the real dashboard. */
  real: false,
}));

// `normalizeSpectatorDraftCode` stays the real one: the page's code
// normalisation is what these assertions are checking, so stubbing it would
// let a broken normalisation pass. Only the store HOOK is replaced, unless a
// test runs the real one.
vi.mock("../../stores/draftSpectatorStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../stores/draftSpectatorStore")>();
  return {
    ...actual,
    useDraftSpectatorStore: (
      selector: (state: Record<string, unknown>) => unknown,
    ) =>
      mocks.real
        ? actual.useDraftSpectatorStore(selector as never)
        : selector({
            draftCode: null,
            status: "idle",
            view: null,
            error: null,
            session: null,
            watchDraft: mocks.watchDraft,
            leave: mocks.leave,
          }),
  };
});

vi.mock("../../services/openPhaseSocket", () => ({ openPhaseSocket: vi.fn() }));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../components/draft/DraftSpectatorDashboard", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/draft/DraftSpectatorDashboard")>();
  return {
    DraftSpectatorDashboard: (props: Parameters<typeof actual.DraftSpectatorDashboard>[0]) =>
      mocks.real ? actual.DraftSpectatorDashboard(props) : null,
  };
});

import { openPhaseSocket } from "../../services/openPhaseSocket";
import { DraftSpectatorPage } from "../DraftSpectatorPage";

class MockWebSocket extends EventTarget {
  readyState = 1;
  send = vi.fn();
  close = vi.fn();

  deliver(message: unknown) {
    this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(message) }));
  }
}

function renderAt(entry: string) {
  return render(
    <MemoryRouter initialEntries={[entry]}>
      <Routes>
        <Route path="/draft-spectator" element={<DraftSpectatorPage />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("DraftSpectatorPage", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.real = false;
  });

  // Unmounting the page leaves the watched draft, closing a real session.
  afterEach(() => {
    cleanup();
    mocks.real = false;
  });

  it("shows each seat's progress on a FIFO pod", async () => {
    mocks.real = true;
    const ws = new MockWebSocket();
    vi.mocked(openPhaseSocket).mockResolvedValue({
      ws: ws as unknown as WebSocket,
      serverInfo: { version: "0.0.0", buildCommit: "test", protocolVersion: 1, mode: "Full" },
      close: () => ws.close(),
    } as unknown as Awaited<ReturnType<typeof openPhaseSocket>>);

    const { container } = renderAt("/draft-spectator?code=fifo01&server=wss%3A%2F%2Fplay.example.com%2Fws");

    // The page's real store opens the spectator socket and asks for the pod.
    await waitFor(() => expect(ws.send).toHaveBeenCalled());
    expect(JSON.parse(ws.send.mock.calls[0]![0] as string)).toEqual({
      type: "SpectateDraft",
      data: { draft_code: "FIFO01" },
    });

    // The server's bootstrap of a public FIFO pod, in its wire keys.
    const seats = ["Alice", "Bob", "Cara", "Dan"].map((display_name, seat_index) => ({
      seat_index,
      display_name,
      is_bot: false,
      connected: true,
      has_submitted_deck: false,
      pick_status: "Pending",
      active_pack_count: 1,
      drafted_card_count: seat_index,
      face_up_draft_cards: [],
      fifo_progress: { completed_steps: seat_index, round_completed_steps: seat_index },
    }));
    act(() => {
      ws.deliver({
        type: "DraftSpectatorView",
        data: {
          view: {
            status: "Drafting",
            kind: "Premier",
            current_pack_number: 0,
            pick_number: 0,
            pass_direction: "Left",
            seats,
            cards_per_pack: 14,
            pick_steps_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: [],
            standings: [],
            current_round: 0,
            tournament_format: "Swiss",
            pod_policy: "Competitive",
            pairings: [],
            match_config: { match_type: "Bo1" },
            flow: "FifoAsync",
            fifo: { session_id: "native-fifo-session", revision: 3, paused: null, review_clock: null },
          },
        },
      });
    });

    await waitFor(() => expect(container.querySelectorAll("[data-seat-progress]")).toHaveLength(seats.length));
    for (const seat of seats) {
      expect(container.querySelector(`[data-seat-progress="${seat.seat_index}"]`)).not.toBeNull();
    }
  });

  it("passes the route's server to watchDraft", () => {
    renderAt(
      "/draft-spectator?code=abc123&server=wss%3A%2F%2Fplay.example.com%2Fws",
    );

    // The code keeps its existing normalisation; the origin rides beside it.
    expect(mocks.watchDraft).toHaveBeenCalledWith("ABC123", "wss://play.example.com/ws");
  });

  it("passes no origin when the route carried none", () => {
    renderAt("/draft-spectator?code=abc123");

    expect(mocks.watchDraft).toHaveBeenCalledWith("ABC123", undefined);
  });
});

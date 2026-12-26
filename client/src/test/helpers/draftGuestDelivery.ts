import { vi } from "vitest";

import type { DraftPlayerView } from "../../adapter/draft-adapter";
import { P2PDraftGuest } from "../../adapter/p2p-draft-guest";
import { P2PDraftHost } from "../../adapter/p2p-draft-host";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import type { TransportConnection } from "../../network/transport";

const GUEST_SEAT = 1;
const GUEST_TOKEN = "guest-token";

/** One end of an in-memory data channel: the bytes it sends reach the other end. */
class LinkedDraftDataConnection extends FakeDraftDataConnection {
  other: LinkedDraftDataConnection | null = null;

  override send(bytes: Uint8Array): void {
    super.send(bytes);
    void this.other?.receiveRaw(bytes);
  }
}

/** The host internals a started pod holds for a seat inside its reconnect window. */
interface StartedHost {
  adapter: {
    getViewForSeat(seat: number): Promise<DraftPlayerView>;
    setSeatConnected(seat: number, connected: boolean): Promise<DraftPlayerView>;
  };
  draftStarted: boolean;
  procedure: { packs_per_player: number; min_deck_size: number };
  seatTokens: Map<number, string>;
  disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
  handleNewConnection(connection: TransportConnection): void;
  dispose(): Promise<void>;
}

/**
 * Deliver the engine's `view` of a guest seat through the production pair: the
 * P2P host sends it, the draft wire encodes and decodes it, and the P2P guest
 * publishes it. Returns the views the guest published, in order: the one in the
 * reconnect acknowledgement, then the one in the host's state update.
 *
 * The caller's test file imports `fake-indexeddb/auto` (the guest records its
 * recovery capability) and installs `draftWorkspaceEngineFakeExports`.
 */
export async function deliverViewToDraftGuest(view: DraftPlayerView): Promise<DraftPlayerView[]> {
  const hostEnd = new LinkedDraftDataConnection();
  const guestEnd = new LinkedDraftDataConnection();
  hostEnd.other = guestEnd;
  guestEnd.other = hostEnd;

  const host = new P2PDraftHost(
    { id: "phase2-ABCDE" } as never, () => () => {},
    { type: "Set", data: { pools: [], sequence: [] } } as never,
    "Premier", 2, "Host", "Swiss", "Competitive",
  ) as unknown as StartedHost;
  host.adapter = { getViewForSeat: async () => view, setSeatConnected: async () => view };
  host.draftStarted = true;
  host.procedure = { packs_per_player: 1, min_deck_size: 40 };
  host.seatTokens.set(GUEST_SEAT, GUEST_TOKEN);
  host.disconnectedSeats.set(GUEST_SEAT, { deadlineAt: Date.now() + 60_000, timer: null });
  const guest = new P2PDraftGuest(
    {} as never, "phase2-ABCDE", guestEnd as unknown as TransportConnection,
    { kind: "reconnect", roomCode: "ABCDE", displayName: "Guest", draftToken: GUEST_TOKEN },
  );
  const published: DraftPlayerView[] = [];
  guest.onEvent((event) => {
    if (event.type === "viewUpdated") published.push(event.view);
  });
  try {
    host.handleNewConnection(hostEnd as unknown as TransportConnection);
    await guest.initialize(undefined, 1);
    await vi.waitFor(() => {
      if (published.length < 2) throw new Error("the guest has not published the host's state update");
    });
    return published;
  } finally {
    // The host first: once it is closed, losing its guest starts no reconnect timer.
    await host.dispose();
    guest.dispose();
    hostEnd.close();
  }
}

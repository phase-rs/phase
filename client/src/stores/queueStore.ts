import { create } from "zustand";

import type { GameFormat, QueueMatchView } from "../adapter/types";
import { useMultiplayerStore, type AmbientLobbyFrame } from "./multiplayerStore";

export type QueueStatus = "idle" | "queued" | "matched";

interface QueueState {
  status: QueueStatus;
  format: GameFormat | null;
  originUrl: string | null;
  queueId: string | null;
  claimToken: string | null;
  pairId: string | null;
  role: "host" | "guest" | null;
  gameCode: string | null;
  counts: Record<string, number>;
  detachLobby: (() => void) | null;
  detachAmbient: (() => void) | null;
  join: (format: GameFormat, originUrl: string) => Promise<void>;
  leave: () => void;
  acceptMatch: () => void;
  dismissMatch: () => void;
  clearLocal: () => void;
  handleFrame: (frame: AmbientLobbyFrame) => void;
}

export const useQueueStore = create<QueueState>((set, get) => ({
  status: "idle",
  format: null,
  originUrl: null,
  queueId: null,
  claimToken: null,
  pairId: null,
  role: null,
  gameCode: null,
  counts: {},
  detachLobby: null,
  detachAmbient: null,

  join: async (format, originUrl) => {
    const mp = useMultiplayerStore.getState();
    const socket = await mp.ensureSubscriptionSocket(originUrl);
    if (!socket) {
      mp.showToast("Could not connect to the lobby");
      return;
    }
    const detachLobby = await mp.subscribeLobby(() => {});
    const detachAmbient = mp.subscribeAmbientLobby((frame, source) => {
      if (source.url === originUrl) get().handleFrame(frame);
    });
    set({
      status: "queued",
      format,
      originUrl,
      queueId: null,
      claimToken: null,
      pairId: null,
      role: null,
      gameCode: null,
      detachLobby,
      detachAmbient,
    });
    socket.ws.send(
      JSON.stringify({
        type: "JoinQueue",
        data: { format, display_name: mp.displayName || "Player" },
      }),
    );
  },

  leave: () => {
    const s = get();
    if (s.originUrl) {
      void useMultiplayerStore
        .getState()
        .ensureSubscriptionSocket(s.originUrl)
        .then((socket) => {
          if (socket && socket.ws.readyState === WebSocket.OPEN) {
            socket.ws.send(JSON.stringify({ type: "LeaveQueue" }));
          }
        });
    }
    get().clearLocal();
  },

  acceptMatch: () => {
    const s = get();
    if (s.status !== "matched" || !s.pairId || !s.format || !s.originUrl) return;
    if (s.role === "guest") {
      if (!s.gameCode) return;
      const url = `/multiplayer?join=${encodeURIComponent(s.gameCode)}@${encodeURIComponent(s.originUrl)}`;
      // The guest's queue entry is still server-side; leave it before joining.
      get().leave();
      window.location.assign(url);
      return;
    }
    window.location.assign(
      `/multiplayer?queueHost=${encodeURIComponent(s.format)}&pair=${encodeURIComponent(s.pairId)}`,
    );
  },

  dismissMatch: () => {
    get().leave();
  },

  clearLocal: () => {
    const s = get();
    s.detachLobby?.();
    s.detachAmbient?.();
    set({
      status: "idle",
      format: null,
      originUrl: null,
      queueId: null,
      claimToken: null,
      pairId: null,
      role: null,
      gameCode: null,
      detachLobby: null,
      detachAmbient: null,
    });
  },

  handleFrame: (frame) => {
    const s = get();
    switch (frame.kind) {
      case "queueJoined":
        if (s.status === "queued" && s.format === frame.format) {
          set({ queueId: frame.queueId, claimToken: frame.claimToken });
        }
        break;
      case "queueUpdate": {
        const counts: Record<string, number> = {};
        for (const row of frame.queues) counts[row.format] = row.waiting;
        set({ counts });
        break;
      }
      case "queueMatched": {
        const pair: QueueMatchView = frame.pair;
        if (pair.host_queue_id === s.queueId) {
          set({
            status: "matched",
            pairId: pair.pair_id,
            role: "host",
            gameCode: pair.game_code ?? null,
          });
        } else if (pair.guest_queue_id === s.queueId) {
          set({
            status: "matched",
            pairId: pair.pair_id,
            role: "guest",
            gameCode: pair.game_code ?? null,
          });
        }
        break;
      }
      case "queuePairCancelled":
        if (frame.pairId === s.pairId) {
          if (frame.reason === "expired") {
            get().leave();
            useMultiplayerStore.getState().showToast("Queue match timed out — queue again");
          } else {
            set({ status: "queued", pairId: null, role: null, gameCode: null });
            useMultiplayerStore.getState().showToast("Opponent left the queue — still waiting");
          }
        }
        break;
      default:
        break;
    }
  },
}));

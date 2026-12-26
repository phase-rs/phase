import i18n from "i18next";
import { create } from "zustand";

import type { GameFormat, QueueMatchView } from "../adapter/types";
import type { PhaseSocketTransport } from "../services/openPhaseSocket";
import { useMultiplayerStore, type AmbientLobbyFrame } from "./multiplayerStore";

export type QueueStatus = "idle" | "joining" | "queued" | "matched";

export interface QueueHostHandoff {
  format: GameFormat;
  originUrl: string;
  pairId: string;
  claimToken: string;
  /** The host joined the public queue under the clean-deck preference. */
  onlyFaceNoUb: boolean;
}

export interface QueueJoinOptions {
  /** Instance default true: only match decks without UB cards. Pass false
   *  when the player has enabled "Allow Universes Beyond cards". */
  onlyFaceNoUb?: boolean;
  /** Whether the joining player's active deck contains a UB card. */
  deckHasUb?: boolean;
}

interface QueueState {
  status: QueueStatus;
  format: GameFormat | null;
  originUrl: string | null;
  queueId: string | null;
  claimToken: string | null;
  pairId: string | null;
  role: "host" | "guest" | null;
  gameCode: string | null;
  /** Last waiting counts per lobby server URL, kept across panel mounts and
   *  AI games so the panel can show them the moment it opens. */
  countsByServer: Record<string, Record<string, number>>;
  hostHandoffPending: boolean;
  onlyFaceNoUb: boolean;
  detachLobby: (() => void) | null;
  detachAmbient: (() => void) | null;
  join: (
    format: GameFormat,
    originUrl: string,
    options?: QueueJoinOptions,
  ) => Promise<boolean>;
  leave: () => void;
  acceptMatch: () => string | null;
  consumeHostHandoff: () => QueueHostHandoff | null;
  dismissMatch: () => void;
  clearLocal: () => void;
  watchCounts: (originUrl: string) => () => void;
  handleFrame: (frame: AmbientLobbyFrame, sourceUrl?: string) => void;
}

interface ActiveJoin {
  originUrl: string;
  format: GameFormat;
  socket: PhaseSocketTransport | null;
  detachLobby: (() => void) | null;
  detachAmbient: (() => void) | null;
  detachClose: (() => void) | null;
  onMessage: ((event: MessageEvent<string>) => void) | null;
  timer: ReturnType<typeof setTimeout> | null;
  resolve: ((admitted: boolean) => void) | null;
  admitted: boolean;
  sent: boolean;
}

let activeJoin: ActiveJoin | null = null;

type QueueToastKey =
  | "queue.connectFailed"
  | "queue.joinFailed"
  | "queue.joinTimeout"
  | "queue.connectionLost"
  | "queue.matchExpired"
  | "queue.opponentLeft";

const QUEUE_TOAST_KEYS = {
  "queue.connectFailed": "multiplayer:queue.connectFailed",
  "queue.joinFailed": "multiplayer:queue.joinFailed",
  "queue.joinTimeout": "multiplayer:queue.joinTimeout",
  "queue.connectionLost": "multiplayer:queue.connectionLost",
  "queue.matchExpired": "multiplayer:queue.matchExpired",
  "queue.opponentLeft": "multiplayer:queue.opponentLeft",
} as const satisfies Record<QueueToastKey, string>;

function toast(key: QueueToastKey): void {
  useMultiplayerStore.getState().showToast(i18n.t(QUEUE_TOAST_KEYS[key]));
}

function cleanupJoin(attempt: ActiveJoin): void {
  if (attempt.timer !== null) clearTimeout(attempt.timer);
  attempt.detachLobby?.();
  attempt.detachAmbient?.();
  attempt.detachClose?.();
  if (attempt.socket && attempt.onMessage) {
    attempt.socket.removeEventListener("message", attempt.onMessage);
  }
  if (activeJoin === attempt) activeJoin = null;
}

function countsFromFrame(frame: Extract<AmbientLobbyFrame, { kind: "queueUpdate" }>): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const row of frame.queues) counts[row.format] = row.waiting;
  return counts;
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
  countsByServer: {},
  hostHandoffPending: false,
  onlyFaceNoUb: true,
  detachLobby: null,
  detachAmbient: null,

  join: async (format, originUrl, options) => {
    if (get().status !== "idle") return false;
    const onlyFaceNoUb = options?.onlyFaceNoUb ?? true;
    const deckHasUb = options?.deckHasUb ?? false;
    set({
      status: "joining",
      format,
      originUrl,
      queueId: null,
      claimToken: null,
      pairId: null,
      role: null,
      gameCode: null,
      hostHandoffPending: false,
      onlyFaceNoUb,
      detachLobby: null,
      detachAmbient: null,
    });

    const attempt: ActiveJoin = {
      originUrl,
      format,
      socket: null,
      detachLobby: null,
      detachAmbient: null,
      detachClose: null,
      onMessage: null,
      timer: null,
      resolve: null,
      admitted: false,
      sent: false,
    };
    activeJoin = attempt;

    return await new Promise<boolean>((resolve) => {
      attempt.resolve = resolve;
      const fail = (key: QueueToastKey) => {
        if (activeJoin !== attempt) return;
        // If the join already left the socket, withdraw it before clearing
        // local state: a late admission would otherwise leave the player
        // queued server-side with no UI, and a retry would be refused as
        // "already queued".
        if (
          attempt.sent
          && attempt.socket
          && attempt.socket.readyState === WebSocket.OPEN
        ) {
          attempt.socket.send(JSON.stringify({ type: "LeaveQueue" }));
        }
        cleanupJoin(attempt);
        set({
          status: "idle",
          format: null,
          originUrl: null,
          queueId: null,
          claimToken: null,
          pairId: null,
          role: null,
          gameCode: null,
          hostHandoffPending: false,
          detachLobby: null,
          detachAmbient: null,
        });
        toast(key);
        resolve(false);
      };

      attempt.timer = setTimeout(() => fail("queue.joinTimeout"), 10_000);

      void (async () => {
        const mp = useMultiplayerStore.getState();
        const socket = await mp.ensureSubscriptionSocket(originUrl);
        if (activeJoin !== attempt) return;
        if (!socket) {
          fail("queue.connectFailed");
          return;
        }
        attempt.socket = socket.ws;

        const detachLobby = await mp.subscribeLobby(() => {});
        if (activeJoin !== attempt) {
          detachLobby?.();
          return;
        }
        attempt.detachLobby = detachLobby;

        const detachAmbient = mp.subscribeAmbientLobby((frame, source) => {
          if (source.url === originUrl) get().handleFrame(frame, originUrl);
        });
        attempt.detachAmbient = detachAmbient;

        const onMessage = (event: MessageEvent<string>) => {
          if (activeJoin !== attempt) return;
          let parsed: { type?: string; data?: Record<string, unknown> } | null = null;
          try {
            parsed = JSON.parse(String(event.data)) as {
              type?: string;
              data?: Record<string, unknown>;
            };
          } catch {
            return;
          }
          if (parsed?.type === "QueueJoined") {
            const data = parsed.data ?? {};
            if (data.format !== format) return;
            if (attempt.timer !== null) {
              clearTimeout(attempt.timer);
              attempt.timer = null;
            }
            attempt.admitted = true;
            const admit = attempt.resolve;
            attempt.resolve = null;
            set({
              status: "queued",
              queueId: typeof data.queue_id === "string" ? data.queue_id : null,
              claimToken: typeof data.claim_token === "string" ? data.claim_token : null,
            });
            admit?.(true);
          } else if (parsed?.type === "Error" && !attempt.admitted) {
            fail("queue.joinFailed");
          }
        };
        attempt.onMessage = onMessage;
        socket.ws.addEventListener("message", onMessage);

        const onClose = () => {
          if (activeJoin !== attempt) return;
          if (attempt.admitted) {
            cleanupJoin(attempt);
            set({
              status: "idle",
              format: null,
              originUrl: null,
              queueId: null,
              claimToken: null,
              pairId: null,
              role: null,
              gameCode: null,
              hostHandoffPending: false,
              detachLobby: null,
              detachAmbient: null,
            });
            toast("queue.connectionLost");
          } else {
            fail("queue.connectionLost");
          }
        };
        attempt.detachClose = () => socket.ws.removeEventListener("close", onClose);
        socket.ws.addEventListener("close", onClose);

        if (socket.ws.readyState !== WebSocket.OPEN) {
          fail("queue.connectFailed");
          return;
        }
        attempt.sent = true;
        socket.ws.send(
          JSON.stringify({
            type: "JoinQueue",
            data: {
              format,
              display_name: mp.displayName || "Player",
              only_face_no_ub: onlyFaceNoUb,
              deck_has_ub: deckHasUb,
            },
          }),
        );
      })().catch(() => fail("queue.connectFailed"));
    });
  },

  leave: () => {
    const s = get();
    if (activeJoin) {
      const attempt = activeJoin;
      cleanupJoin(attempt);
      const resolve = attempt.resolve;
      attempt.resolve = null;
      resolve?.(false);
    }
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
    if (s.status !== "matched" || !s.pairId || !s.format || !s.originUrl) return null;
    if (s.role === "guest") {
      if (!s.gameCode) return null;
      const url = `/multiplayer?join=${encodeURIComponent(s.gameCode)}@${encodeURIComponent(s.originUrl)}&queue=1`;
      // The guest's queue entry is still server-side; leave it before joining.
      get().leave();
      return url;
    }
    set({ hostHandoffPending: true });
    return "/multiplayer";
  },

  consumeHostHandoff: () => {
    const s = get();
    if (
      !s.hostHandoffPending
      || s.status !== "matched"
      || s.role !== "host"
      || !s.pairId
      || !s.claimToken
      || !s.format
      || !s.originUrl
    ) {
      return null;
    }
    set({ hostHandoffPending: false });
    return {
      format: s.format,
      originUrl: s.originUrl,
      pairId: s.pairId,
      claimToken: s.claimToken,
      onlyFaceNoUb: s.onlyFaceNoUb,
    };
  },

  dismissMatch: () => {
    get().leave();
  },

  clearLocal: () => {
    if (activeJoin) {
      const attempt = activeJoin;
      cleanupJoin(attempt);
      const resolve = attempt.resolve;
      attempt.resolve = null;
      resolve?.(false);
    }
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
      hostHandoffPending: false,
      detachLobby: null,
      detachAmbient: null,
    });
  },

  watchCounts: (originUrl) => {
    const detach = useMultiplayerStore.getState().subscribeAmbientLobby((frame, source) => {
      if (source.url !== originUrl) return;
      if (frame.kind === "queueUpdate") {
        set((state) => ({
          countsByServer: {
            ...state.countsByServer,
            [source.url]: countsFromFrame(frame),
          },
        }));
      }
    });
    return () => {
      detach();
    };
  },

  handleFrame: (frame, sourceUrl) => {
    const s = get();
    switch (frame.kind) {
      case "queueJoined":
        if (
          (s.status === "joining" || s.status === "queued")
          && s.format === frame.format
          && s.queueId === null
        ) {
          set({ status: "queued", queueId: frame.queueId, claimToken: frame.claimToken });
        }
        break;
      case "queueUpdate": {
        const url = sourceUrl ?? s.originUrl;
        if (!url) break;
        const counts = countsFromFrame(frame);
        set((state) => ({
          countsByServer: { ...state.countsByServer, [url]: counts },
        }));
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
          if (pair.game_code) {
            // The claim consumed both queue memberships; release the queue
            // connection's stale owner id so the host can queue again.
            get().leave();
          }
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
            toast("queue.matchExpired");
          } else {
            set({ status: "queued", pairId: null, role: null, gameCode: null });
            toast("queue.opponentLeft");
          }
        }
        break;
      default:
        break;
    }
  },
}));

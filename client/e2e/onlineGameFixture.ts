import { expect, type Page, type WebSocketRoute } from "@playwright/test";
import type { GameAction, GameEvent, GameLogEntry, LegalActionsResult, ViewerInteraction } from "../src/adapter/types";
import { PROTOCOL_VERSION } from "../src/generated/protocol-versions";

// The browser joins through its real adapter. Playwright supplies the server frames.
const WS_ENDPOINT = "wss://attack-target-e2e.example/ws";

export async function openOnlineFixture(page: Page, initialState: Record<string, unknown>, {
  database,
  playerCount,
  images = {},
  yourPlayer = 0,
  resume = false,
  afterSelectCards,
  preferences = {},
  legalActions,
  legalActionsByObject,
  offersPass = false,
  offersPassTurn = false,
  afterPass,
  passTurnInteractions,
  loseFirstPassReply,
  afterStop,
  viewerInteraction,
}: {
  database: Record<string, unknown>;
  playerCount: number;
  images?: Record<string, unknown>;
  yourPlayer?: number;
  resume?: boolean | Promise<void>;
  afterSelectCards?: Record<string, unknown>;
  preferences?: Record<string, unknown>;
  /** What the server says the viewer may do; by default nothing is offered. */
  legalActions?: GameAction[];
  legalActionsByObject?: Record<string, GameAction[]>;
  /** The server offers the viewer a bound pass. A new decision gets a new offer. `passes` holds those taken. */
  offersPass?: boolean;
  offersPassTurn?: boolean;
  /** The board the server answers the first pass with, offering the viewer nothing: somebody else decides on it. */
  afterPass?: Record<string, unknown>;
  /** Viewer projections before the pass and on the board it leaves behind. */
  passTurnInteractions?: { before: ViewerInteraction; after: ViewerInteraction };
  /** Accept the first pass, then close the socket at this signal without answering it. */
  loseFirstPassReply?: Promise<void>;
  /** Authoritative response to Stop passing after the first pass. */
  afterStop?: { state: Record<string, unknown>; viewerInteraction: ViewerInteraction };
  viewerInteraction?: LegalActionsResult["viewerInteraction"];
}) {
  const offered = {
    ...(legalActions ? { legal_actions: legalActions } : {}),
    ...(legalActionsByObject ? { legal_actions_by_object: legalActionsByObject } : {}),
    ...(viewerInteraction ? { viewer_interaction: viewerInteraction } : {}),
  };
  let state = initialState;
  const fullKey = { game_code: "GAME01", generation: 1 };
  const playerToken = "e2e-player-token";
  let stateRevision = 1;
  const sockets: WebSocketRoute[] = [];
  const actions: { socket: WebSocketRoute; action: GameAction }[] = [];
  const takebackResponses: boolean[] = [];
  const passes: string[] = [];
  const passTurns: string[] = [];
  let passOffer = 0;
  const passTurnSubmission = () => ({
    interactionId: `pass-turn.0.${passOffer}`,
    response: { type: "choose", data: { choiceId: `pass-turn.0.${passOffer}.pass-turn` } },
  });
  const theirs = () => state === afterPass || state === afterStop?.state;
  const projection = () => {
    if (afterStop && state === afterStop.state) return { viewer_interaction: afterStop.viewerInteraction };
    return passTurnInteractions
      ? { viewer_interaction: theirs() ? passTurnInteractions.after : passTurnInteractions.before }
      : {};
  };
  const shown = () => (offersPass && !theirs() ? {
    ...state,
    derived: {
      ...(state.derived as Record<string, unknown> | undefined),
      pass_destination: { type: "Step", data: "BeginCombat" },
      pass_submission: { interactionId: `pass-${passOffer}`, response: { type: "choose", data: { choiceId: "pass" } } },
      ...(offersPassTurn ? { pass_turn_submission: passTurnSubmission() } : {}),
    },
  } : state);
  const sendStarted = (socket: WebSocketRoute) => socket.send(JSON.stringify({
    type: "GameStarted",
    data: {
      state_revision: stateRevision,
      state: shown(),
      your_player: yourPlayer,
      player_token: playerToken,
      full_key: fullKey,
      ...offered,
      ...projection(),
    },
  }));
  /** Send an update the viewer did not ask for, as another seat's action does. */
  const deliver = (next: Record<string, unknown>, events: GameEvent[], logEntries?: GameLogEntry[]) => {
    state = next;
    passOffer += 1;
    stateRevision += 1;
    sockets[sockets.length - 1].send(JSON.stringify({
      type: "StateUpdate",
      data: { state_revision: stateRevision, state: shown(), events, log_entries: logEntries, full_key: fullKey, ...offered, ...projection() },
    }));
  };
  await page.routeWebSocket(WS_ENDPOINT, (socket) => {
    sockets.push(socket);
    // ServerHello: openPhaseSocket.ts:430-443 parses these four fields.
    socket.send(JSON.stringify({
      type: "ServerHello",
      data: {
        server_version: "0.0.0-test",
        build_commit: "test",
        protocol_version: PROTOCOL_VERSION,
        mode: "Full",
      },
    }));
    socket.onMessage(async (raw) => {
      const message = JSON.parse(String(raw)) as {
        type?: string;
        data?: { game_code?: string; action?: GameAction; approve?: boolean; submission?: ReturnType<typeof passTurnSubmission> };
      };
      if (message.type === "JoinGameWithPassword") {
        // The join setup frame: ws-adapter.ts:2274-2283.
        expect(message.data?.game_code).toBe("GAME01");
        sendStarted(socket);
      } else if (message.type === "Action") {
        const action = message.data?.action;
        if (action) actions.push({ socket, action });
        if (action?.type === "SelectCards" && afterSelectCards) state = afterSelectCards;
        if (action?.type === "CancelAutoPass" && afterStop) state = afterStop.state;
        // The preference sync sends SetPhaseStops/SetPriorityPassingMode through
        // submitAction; an uncorrelated StateUpdate settles the pending command
        // (submissionSlot.ts:61-69) and carries the Full key the follow-up guard
        // requires (ws-adapter.ts:4464-4466, 5002-5004).
        stateRevision += 1;
        socket.send(JSON.stringify({
          type: "StateUpdate",
          data: { state_revision: stateRevision, state: shown(), events: [], full_key: fullKey, ...offered, ...projection() },
        }));
      } else if (message.type === "Interaction" && offersPass) {
        // Record every Pass turn attempt, even if the authority rejects its stale offer.
        const submission = message.data?.submission;
        if (offersPassTurn && submission?.interactionId.startsWith("pass-turn.")) {
          passTurns.push(submission.response.data.choiceId);
          const current = passTurnSubmission();
          if (submission.interactionId !== current.interactionId || submission.response.data.choiceId !== current.response.data.choiceId) return;
        } else {
          if (submission?.interactionId !== `pass-${passOffer}`) return;
          passes.push(submission.interactionId);
          if (afterPass && passes.length === 1) state = afterPass;
        }
        passOffer += 1;
        stateRevision += 1;
        if (loseFirstPassReply && passes.length === 1) {
          await loseFirstPassReply;
          await socket.close({ code: 1011, reason: "Reply lost after accepting pass" });
          return;
        }
        socket.send(JSON.stringify({
          type: "StateUpdate",
          data: { state_revision: stateRevision, state: shown(), events: [], full_key: fullKey, ...(theirs() ? { legal_actions: [] } : offered), ...projection() },
        }));
      } else if (message.type === "RespondTakeback" && typeof message.data?.approve === "boolean") {
        takebackResponses.push(message.data.approve);
      } else if (message.type === "Reconnect") {
        expect(message.data).toMatchObject({ game_code: "GAME01", player_token: playerToken, full_key: fullKey });
        if (resume) {
          await resume;
          sendStarted(socket);
        } else {
          socket.send(JSON.stringify({
            type: "Error",
            data: { message: "The game session ended", code: "game_not_found" },
          }));
        }
      }
    });
  });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: images }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((overrides) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none",
        nativeEngineEnabled: false, logPanelLastChoice: "closed", multiplayerSplitLayoutNudgeDismissed: true,
        priorityPassingMode: "FullControl",
        ...overrides,
      },
    }));
  }, preferences);
  await page.goto(
    `/game/attack-target-e2e-ws?mode=join&code=GAME01&server=${encodeURIComponent(WS_ENDPOINT)}&players=${playerCount}`,
  );
  return { sockets, actions, passes, passTurns, deliver, takebackResponses };
}

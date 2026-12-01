import { P2PGuestAdapter, P2PHostAdapter } from "../../adapter/p2p-adapter";
import type { GameAction, GameEvent, PhaseStop, SubmitResult } from "../../adapter/types";
import type { WasmAdapter } from "../../adapter/wasm-adapter";
import { formatMetadata } from "../../data/formatRegistry";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { decodeWireMessage, type P2PMessage } from "../../network/protocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { p2pFinalStateCommitment, type P2PTerminalResult } from "../../services/p2pTerminalResult";

function gate() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

function requirePremise(value: unknown, message: string): asserts value {
  if (!value) throw new Error(`Settlement proof premise: ${message}`);
}

async function until(predicate: () => boolean): Promise<void> {
  const deadline = performance.now() + 15_000;
  while (!predicate()) {
    if (performance.now() >= deadline) throw new Error("Settlement proof timed out waiting for its barrier");
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

/** Only channel delivery is controlled. Host and guest run in separate browser
 * contexts, with independent IndexedDB, production PeerSession FIFOs and the
 * real WASM worker. Closing an endpoint does not notify its partner, allowing
 * inspection of bytes published after the old guest's terminal teardown. */
class BinaryConnection extends FakeDataConnection {
  readonly peer = "settlement-proof";
  dropNextTerminal = false;
  droppedTerminals = 0;

  override send(data: unknown): void {
    requirePremise(data instanceof Uint8Array, "the production peer sends binary envelopes");
    super.send(data);
    const relay = Reflect.get(globalThis, "relaySettlementBytes") as (bytes: number[]) => Promise<void>;
    this.pendingDecodes.push((async () => {
      if (this.dropNextTerminal && (await decodeWireMessage(data)).type === "terminal_result") {
        this.dropNextTerminal = false;
        this.droppedTerminals += 1;
        return;
      }
      await relay(Array.from(data));
    })());
  }
}

const channel = new BinaryConnection();
const peer = { id: "settlement-proof", destroy() {} } as unknown as TransportPeer;
const deck = { player: { main_deck: Array<string>(40).fill("Mountain"), sideboard: [] } };
Reflect.set(globalThis, "receiveSettlementBytes", (bytes: number[]) => channel.simulateData(new Uint8Array(bytes)));

type GuestReport = {
  outcome: { status: string; error: string; events: GameEvent[] };
  order: string[];
  requestId?: number;
  acceptedTerminals: P2PTerminalResult[];
  receipts: P2PTerminalResult[];
};

function callGuest<T = void>(method: string, args: unknown[] = []): Promise<T> {
  const call = Reflect.get(globalThis, "callSettlementGuest") as (method: string, args: unknown[]) => Promise<T>;
  return call(method, args);
}

Reflect.set(globalThis, "initializeSettlementGuest", async () => {
  const guest = new P2PGuestAdapter(deck, peer, "settlement-proof", channel as unknown as TransportConnection);
  const terminal = gate();
  const terminalAttempt = gate();
  const acceptedTerminals: P2PTerminalResult[] = [];
  const order: string[] = [];
  const outcome = { status: "pending", error: "", events: [] as GameEvent[] };
  let submission: Promise<void> | null = null;
  guest.onEvent((event) => {
    if (event.type === "terminalResult") {
      acceptedTerminals.push(event.result);
      terminalAttempt.resolve();
      order.push("terminal");
      terminal.resolve();
    }
    if (event.type === "terminalUnavailable") terminalAttempt.resolve();
  });
  Reflect.set(globalThis, "settlementGuest", {
    initializeGame: () => guest.initializeGame(),
    submitAction: (action: GameAction, actor: number) => guest.submitAction(action, actor),
    startPass: () => {
      channel.sent.length = 0;
      submission = guest.submitAction({ type: "PassPriority" }, 1).then((result) => {
        outcome.status = "resolved";
        outcome.events = result.events;
        order.push("resolved");
      }, (error: unknown) => {
        outcome.status = "rejected";
        outcome.error = error instanceof Error ? error.message : String(error);
        order.push("rejected");
      });
    },
    waitSubmission: async () => {
      await submission;
      await channel.getSentMessages();
    },
    waitTerminal: () => terminal.promise,
    waitTerminalAttempt: () => terminalAttempt.promise,
    finalBoardCommitment: async () => p2pFinalStateCommitment(await guest.getState()),
    report: (): GuestReport => {
      const request = (channel.sent as P2PMessage[]).find((frame) => frame.type === "action");
      const receipts = (channel.sent as P2PMessage[])
        .filter((frame) => frame.type === "terminal_result_receipt")
        .map((frame) => frame.result);
      return { outcome, order, acceptedTerminals, receipts, requestId: request?.type === "action" ? request.requestId : undefined };
    },
    dispose: () => guest.dispose(),
  });
  await guest.initialize();
});

/** Schedule the production sweep explicitly so it cannot recover the dropped
 * statement before the queued preference has had its turn in the FIFO. */
async function runQueuedPreferenceProof(
  host: P2PHostAdapter,
  wasm: WasmAdapter,
  hostChannel: BinaryConnection,
  oracleText: string,
) {
  const delivery = host as unknown as {
    deliveryQueue: Promise<void>;
    redeliveryTimer: number | null;
    queueLaggingRedeliveries(): void;
    terminalResultReceipts: Set<number>;
  };
  window.clearInterval(delivery.redeliveryTimer ?? undefined);
  delivery.redeliveryTimer = null;
  const originalSnapshot = wasm.getSnapshot.bind(wasm);
  const closingReadEntered = gate();
  const releaseClosingRead = gate();
  let holdClosingRead = true;
  wasm.getSnapshot = async () => {
    if (holdClosingRead) {
      holdClosingRead = false;
      closingReadEntered.resolve();
      await releaseClosingRead.promise;
    }
    return originalSnapshot();
  };
  try {
    const hostPass = host.submitAction({ type: "PassPriority" }, 0);
    void hostPass.catch(() => {});
    await closingReadEntered.promise;
    const before = (await originalSnapshot()).state;
    requirePremise(before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1, "the host pass has given the guest priority while its closing read is held");
    requirePremise(before.players[1].life === 3 && before.stack.length === 1, "the guest still faces the unresolved lethal Bolt");
    await hostChannel.getSentMessages();
    hostChannel.sent.length = 0;
    const passEvents: GameEvent[] = [];
    host.onEvent((event) => {
      if (event.type === "stateChanged") passEvents.push(...event.events);
    });

    const hostPassQueue = delivery.deliveryQueue;
    await callGuest("startPass");
    await until(() => delivery.deliveryQueue !== hostPassQueue);
    const finishingQueue = delivery.deliveryQueue;
    const finished = (await originalSnapshot()).state;
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 0, "the guest's real pass resolved lethal Bolt before its publication");
    requirePremise(finished.players[1].life === 0 && finished.stack.length === 0, "Bolt dealt exactly 3 damage and left the stack");
    const stopsBefore = finished.phase_stops?.[0] ?? [];
    const stops: PhaseStop[] = stopsBefore.length === 0 ? [{ phase: "End", scope: "AllTurns" }] : [];
    const preference = host.submitAction({ type: "SetPhaseStops", data: { stops } }, 0);
    void preference.catch(() => {});
    await until(() => delivery.deliveryQueue !== finishingQueue);
    const afterPreference = (await originalSnapshot()).state;
    const stopsAfter = afterPreference.phase_stops?.[0] ?? [];
    requirePremise(JSON.stringify(stopsAfter) === JSON.stringify(stops) && JSON.stringify(stopsAfter) !== JSON.stringify(stopsBefore), "the changed phase stop applied and queued behind the finishing publication");
    requirePremise(afterPreference.waiting_for.type === "GameOver" && afterPreference.players[1].life === 0 && afterPreference.stack.length === 0, "the queued preference leaves the lethal resolution intact");
    const publicationsBeforeRelease = ((await hostChannel.getSentMessages()) as P2PMessage[])
      .filter((frame) => frame.type === "state_update" || frame.type === "terminal_result").length;
    requirePremise(publicationsBeforeRelease === 0, "both publications are still blocked behind the host pass's closing read");
    const statusBeforeFinalPublication = (await callGuest<GuestReport>("report")).outcome.status;
    requirePremise(statusBeforeFinalPublication === "pending", "the lethal pass still awaits its correlated publication");

    hostChannel.dropNextTerminal = true;
    releaseClosingRead.resolve();
    await Promise.all([hostPass, preference]);
    await callGuest("waitSubmission");
    const beforeRecovery = [...await hostChannel.getSentMessages()] as P2PMessage[];
    const firstTerminal = beforeRecovery.find((frame) => frame.type === "terminal_result");
    requirePremise(firstTerminal?.type === "terminal_result" && hostChannel.droppedTerminals === 1, "only the first production terminal statement was dropped");
    const settled = await callGuest<GuestReport>("report");
    const finalBoardCommitment = await callGuest<string>("finalBoardCommitment");

    // This is the interval's real callback, including nomination, the delivery
    // FIFO, reconnectHandoff, terminal validation and recipient-bound replay.
    delivery.queueLaggingRedeliveries();
    await delivery.deliveryQueue;
    const frames = (await hostChannel.getSentMessages()) as P2PMessage[];
    const recoveryFrames = frames.slice(beforeRecovery.length);
    if (recoveryFrames.some((frame) => frame.type === "terminal_result")) {
      // Observe acceptance OR rejection; a bad binding must fail assertions,
      // not leave this proof waiting forever for a successful terminal.
      await callGuest("waitTerminalAttempt");
      await callGuest("waitSubmission");
    }
    const { outcome, order, requestId, acceptedTerminals, receipts } = await callGuest<GuestReport>("report");
    requirePremise(requestId !== undefined, "the guest sent the pass through the production binary decoder");
    const answer = frames.find((frame) => frame.type === "state_update" && frame.requestId === requestId);
    const recoveryBoard = recoveryFrames.find((frame) => frame.type === "state_update");
    const statements = frames.filter((frame) => frame.type === "terminal_result");
    return {
      oracleText,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      passEvents,
      laterPreference: null,
      prematureTerminals: publicationsBeforeRelease,
      statusBeforeFinalPublication,
      zeroCountResults: [],
      zeroCountPublications: 0,
      outcome,
      order,
      answerRevision: answer?.type === "state_update" ? answer.revision : null,
      answerWaiting: answer?.type === "state_update" ? answer.state.waiting_for : null,
      answerCommitment: answer?.type === "state_update" ? await p2pFinalStateCommitment(answer.state) : null,
      terminalCommitments: statements.map((frame) => frame.result.finalStateCommitment),
      terminalRevisions: statements.map((frame) => frame.result.revision),
      answerIndex: frames.indexOf(answer!),
      terminalIndex: frames.findIndex((frame) => frame.type === "terminal_result"),
      recovery: {
        stopsBefore,
        stopsAfter,
        publicationsBeforeRelease,
        droppedTerminals: hostChannel.droppedTerminals,
        statusBeforeRecovery: settled.outcome.status,
        orderBeforeRecovery: settled.order,
        publishedRevisions: beforeRecovery.filter((frame) => frame.type === "state_update").map((frame) => frame.revision),
        revision: recoveryBoard?.type === "state_update" ? recoveryBoard.revision : null,
        commitment: recoveryBoard?.type === "state_update" ? await p2pFinalStateCommitment(recoveryBoard.state) : null,
        finalBoardCommitment,
        issuedTerminal: firstTerminal.result,
        acceptedTerminals,
        receipts,
        hostAcknowledged: delivery.terminalResultReceipts.has(1),
      },
    };
  } finally {
    releaseClosingRead.resolve();
    wasm.getSnapshot = originalSnapshot;
  }
}

async function runP2PSettlementProof(point: "viewer" | "closing-read" | "zero-count" | "after-pass" | "queued-after-pass") {
  const hostChannel = channel;
  const guest = {
    submitAction: (action: GameAction, actor: number) => callGuest<SubmitResult>("submitAction", [action, actor]),
  };
  let connect!: (connection: TransportConnection) => void;
  const format = formatMetadata("Limited")!.default_config;
  const host = new P2PHostAdapter(deck, peer, (handler) => {
    connect = handler;
    return () => {};
  }, 2, { ...format, allow_debug_actions: true });
  // Query barriers alter scheduling only: every result still comes from WASM.
  const { wasm } = host as unknown as { wasm: WasmAdapter };
  const originalSnapshot = wasm.getSnapshot.bind(wasm);
  const originalProjection = wasm.getViewerTransitionSnapshot.bind(wasm);
  const ambientEntered = gate();
  const releaseAmbient = gate();
  const guestProjectionEntered = gate();
  const releaseGuestProjection = gate();
  try {
    await host.initialize();
    connect(hostChannel as unknown as TransportConnection);
    Reflect.set(globalThis, "settlementHostReady", true);
    await until(() => host.getPlayerSlots()[1]?.kind.type === "JoinedHuman");
    await host.initializeGame();
    await callGuest("initializeGame");

    // Keep real opening hands, then use supported sandbox setup actions. No
    // restored/synthetic board, terminal result, or mocked reducer is installed.
    for (let step = 0; step < 8; step++) {
      const waiting = (await host.getState()).waiting_for;
      if (waiting.type === "Priority") break;
      if (waiting.type === "MulliganDecision") {
        const pending = waiting.data.pending.find((candidate) =>
          !waiting.data.declared?.some((declared) => declared.player === candidate.player));
        requirePremise(pending, "an undeclared mulligan seat exists");
        await (pending.player === 0 ? host : guest).submitAction({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, pending.player);
      } else if (waiting.type === "ChooseStartingPlayer") {
        await (waiting.data.player === 0 ? host : guest).submitAction({ type: "ChooseStartingPlayer", data: { player: 0 } }, waiting.data.player);
      } else {
        throw new Error(`Unexpected opening decision: ${waiting.type}`);
      }
    }
    requirePremise((await host.getState()).waiting_for.type === "Priority", "opening decisions reached priority");
    await host.submitAction({ type: "Debug", data: { type: "SetPhase", data: { phase: "PreCombatMain", active_player: 0 } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "SetLife", data: { player_id: 1, life: 3 } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "CreateCard", data: {
      card_name: "Lightning Bolt", owner: 0, zone: "Hand", run_etb: false,
      nonlegendary: false, creation_kind: "Card", count: 1,
    } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Red"] } } }, 0);
    const face = await wasm.getCardFaceData("Lightning Bolt") as { oracle_text: string };
    requirePremise(face.oracle_text === "Lightning Bolt deals 3 damage to any target.", "the loaded card has Lightning Bolt's printed text");
    const bolt = Object.values((await host.getState()).objects).find((object) => object.name === "Lightning Bolt" && object.zone === "Hand");
    requirePremise(bolt, "Lightning Bolt is in the host's hand");
    await host.submitAction({ type: "CastSpell", data: {
      object_id: bolt.id, card_id: bolt.card_id, targets: [], payment_mode: { type: "Auto" },
    } }, 0);
    requirePremise((await host.getState()).waiting_for.type === "TargetSelection", "Bolt asks for its real target");
    await host.submitAction({ type: "SelectTargets", data: { targets: [{ Player: 1 }] } }, 0);
    const payment = (await host.getState()).waiting_for;
    if (payment.type === "ManaPayment") {
      requirePremise(payment.data.player === 0, "the host pays for its Bolt");
      // Same confirmation action as ManaPaymentUI.handlePay; PayMana is a
      // Phyrexian shard choice, not a GameAction.
      await host.submitAction({ type: "PassPriority" }, 0);
    }
    const cast = await host.getState();
    requirePremise(cast.waiting_for.type === "Priority" && cast.waiting_for.data.player === 0, "host holds priority after casting");
    requirePremise(cast.stack.length === 1 && cast.stack[0].source_id === bolt.id, "Bolt is the only spell on the stack");
    if (point === "queued-after-pass") {
      return await runQueuedPreferenceProof(host, wasm, hostChannel, face.oracle_text);
    }
    await host.submitAction({ type: "PassPriority" }, 0);
    const before = await host.getState();
    requirePremise(before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1, "guest has the final pass");
    requirePremise(before.players[1].life === 3 && before.stack.length === 1, "guest is at 3 life with Bolt unresolved");
    await hostChannel.getSentMessages();
    hostChannel.sent.length = 0;
    const passEvents: GameEvent[] = [];
    host.onEvent((event) => {
      if (event.type === "stateChanged") passEvents.push(...event.events);
    });

    let holdAmbient = point !== "after-pass";
    let holdGuestProjection = false;
    wasm.getViewerTransitionSnapshot = async (...args) => {
      if (point !== "closing-read" && holdAmbient) {
        holdAmbient = false;
        ambientEntered.resolve();
        await releaseAmbient.promise;
      }
      return originalProjection(...args);
    };
    wasm.getSnapshot = async () => {
      if (point === "closing-read" && holdAmbient) {
        holdAmbient = false;
        ambientEntered.resolve();
        await releaseAmbient.promise;
      } else if (holdGuestProjection) {
        holdGuestProjection = false;
        guestProjectionEntered.resolve();
        await releaseGuestProjection.promise;
      }
      return originalSnapshot();
    };
    let ambient: Promise<SubmitResult> | null = null;
    if (point !== "after-pass") {
      ambient = host.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 0);
      await ambientEntered.promise;
      const unchanged = (await originalSnapshot()).state;
      requirePremise(unchanged.waiting_for.type === "Priority" && unchanged.waiting_for.data.player === 1 && unchanged.stack.length === 1, "SetPhaseStops leaves the guest's final priority decision unchanged");
    }
    holdGuestProjection = true;
    await callGuest("startPass");
    await guestProjectionEntered.promise;
    const finished = (await originalSnapshot()).state;
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 0, "the guest's real pass resolved lethal Bolt");
    requirePremise(finished.players[1].life === 0 && finished.stack.length === 0, "Bolt dealt exactly 3 damage and left the stack");
    let laterPreference: {
      stopsBefore: PhaseStop[];
      stopsAfter: PhaseStop[];
      publishedFinalBoard: boolean;
    } | null = null;
    if (point === "after-pass") {
      requirePremise((await callGuest<GuestReport>("report")).outcome.status === "pending", "the applied lethal pass still awaits its publication");
      const stopsBefore = finished.phase_stops?.[0] ?? [];
      const stops: PhaseStop[] = stopsBefore.length === 0 ? [{ phase: "End", scope: "AllTurns" }] : [];
      const beforePreference = (await hostChannel.getSentMessages()).length;
      await host.submitAction({ type: "SetPhaseStops", data: { stops } }, 0);
      const afterPreference = (await originalSnapshot()).state;
      requirePremise(afterPreference.waiting_for.type === "GameOver" && afterPreference.players[1].life === 0 && afterPreference.stack.length === 0, "the later preference leaves the lethal resolution intact");
      requirePremise(JSON.stringify(afterPreference.phase_stops?.[0] ?? []) === JSON.stringify(stops), "the engine accepted the changed phase stop after the lethal pass applied");
      const preferenceFrames = ((await hostChannel.getSentMessages()) as P2PMessage[]).slice(beforePreference);
      laterPreference = {
        stopsBefore,
        stopsAfter: afterPreference.phase_stops?.[0] ?? [],
        publishedFinalBoard: preferenceFrames.some((frame) =>
          frame.type === "state_update"
          && frame.requestId === undefined
          && frame.completedRequestId === undefined
          && frame.state.waiting_for.type === "GameOver"
          && frame.state.players[1].life === 0
          && frame.state.stack.length === 0),
      };
      requirePremise(laterPreference.publishedFinalBoard, "the later preference published the final board without the held command's completion");
    } else {
      releaseAmbient.resolve();
      await ambient;
    }
    const premature = ((await hostChannel.getSentMessages()) as P2PMessage[])
      .filter((frame) => frame.type === "terminal_result");
    // At REVIEWED_HEAD this drain durably accepts the ambient terminal and
    // rejects the applied command before its correlated publication can run.
    if (premature.length > 0) await callGuest("waitTerminal");
    const statusBeforeFinalPublication = (await callGuest<GuestReport>("report")).outcome.status;
    const zeroCountResults: Array<{ kind: string; events: number; logEntries: number }> = [];
    let zeroCountPublications = 0;
    if (point === "zero-count" && premature.length === 0) {
      // The finishing pass has applied, but its publication is still held.
      // Each accepted no-op must leave that publication's generation current.
      const beforeNoOps = (await hostChannel.getSentMessages()).length;
      const noOps: GameAction[] = [
        { type: "Debug", data: { type: "CreateCard", data: {
          card_name: "Lightning Bolt", owner: 0, zone: "Hand", run_etb: false,
          nonlegendary: false, creation_kind: "Card", count: 0,
        } } },
        { type: "Debug", data: { type: "CreateToken", data: {
          request: { type: "Custom", data: { owner: 0, characteristics: {
            display_name: "Mountain", power: null, toughness: null,
            core_types: ["Land"], subtypes: ["Mountain"], supertypes: ["Basic"],
            colors: [], keywords: [],
          } } }, run_etb: false, count: 0,
        } } },
        { type: "Debug", data: { type: "CreateTokenCopy", data: {
          source_id: bolt.id, owner: 0, nonlegendary: false, count: 0,
        } } },
      ];
      for (const action of noOps) {
        requirePremise(action.type === "Debug", "the no-op witness is a sandbox create");
        const result = await host.submitAction(action, 0);
        zeroCountResults.push({
          kind: action.data.type, events: result.events.length, logEntries: result.log_entries?.length ?? 0,
        });
      }
      requirePremise(JSON.stringify((await originalSnapshot()).state) === JSON.stringify(finished), "zero-count creates leave the real final state unchanged");
      zeroCountPublications = ((await hostChannel.getSentMessages()) as P2PMessage[])
        .slice(beforeNoOps).filter((frame) => frame.type === "state_update" || frame.type === "state_withheld").length;
    }
    releaseGuestProjection.resolve();
    await callGuest("waitSubmission");
    // waitSubmission drains the submitting peer's handler and publication.
    // A missing terminal must fail an assertion, not hang this proof.
    const frames = (await hostChannel.getSentMessages()) as P2PMessage[];
    const statements = frames.filter((frame) => frame.type === "terminal_result");
    if (statements.length > 0) await callGuest("waitTerminal");
    const { outcome, order, requestId } = await callGuest<GuestReport>("report");
    requirePremise(requestId !== undefined, "the guest sent a correlated action through the binary peer decoder");
    const answer = frames.find((frame) => frame.type === "state_update" && frame.requestId === requestId);
    return {
      oracleText: face.oracle_text,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      prematureTerminals: premature.length,
      statusBeforeFinalPublication,
      outcome,
      order,
      passEvents,
      laterPreference,
      recovery: null,
      zeroCountResults,
      zeroCountPublications,
      answerRevision: answer?.type === "state_update" ? answer.revision : null,
      answerWaiting: answer?.type === "state_update" ? answer.state.waiting_for : null,
      answerCommitment: answer?.type === "state_update" ? await p2pFinalStateCommitment(answer.state) : null,
      terminalCommitments: statements.map((frame) => frame.result.finalStateCommitment),
      terminalRevisions: statements.map((frame) => frame.result.revision),
      answerIndex: frames.indexOf(answer!),
      terminalIndex: frames.findIndex((frame) => frame.type === "terminal_result"),
    };
  } finally {
    releaseAmbient.resolve();
    releaseGuestProjection.resolve();
    wasm.getSnapshot = originalSnapshot;
    wasm.getViewerTransitionSnapshot = originalProjection;
    await callGuest("dispose").catch(() => {});
    host.dispose();
  }
}

Reflect.set(globalThis, "runP2PSettlementProof", runP2PSettlementProof);

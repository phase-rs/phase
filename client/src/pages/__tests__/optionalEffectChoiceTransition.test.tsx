import { paymentFrame } from "../../adapter/__tests__/resolutionPaymentFixture";
/**
 * Issue #459 — P0 softlock regression test.
 *
 * Repro: Ob Nixilis, the Fallen on the battlefield → play a land → the
 * optional+targeted landfall trigger produces a two-stage WaitingFor prompt
 * sequence `TriggerTargetSelection → Priority → OptionalEffectChoice`. The
 * bug report: after target selection the game hangs on "Waiting" — neither
 * landfall trigger resolves and the `OptionalEffectModal` never appears.
 *
 * A debugger review proved the engine emits a fully-actionable
 * `OptionalEffectChoice` for every reachable state (engine-innocent — see
 * `crates/engine/tests/integration/integration_landfall.rs`). The defect is
 * in the frontend display layer.
 *
 * Root cause: `dispatchAction` (`client/src/game/dispatch.ts`) de-duplicates
 * "rapid double-clicks" by comparing only the `GameAction` payload, ignoring
 * the `actor`. During the intervening priority round the human passes
 * priority (`PassPriority`, actor 0); the AI controller then passes priority
 * for its seat (`PassPriority`, actor 1) while the human's identical action
 * is still in flight. The de-dup wrongly treats the AI's pass as a duplicate
 * of the human's and silently drops it — so the trigger never resolves and
 * the game softlocks at `Priority{player:1}`, showing "Waiting".
 *
 * This drives the REAL `dispatchAction` pipeline with a scripted adapter
 * replaying the exact engine `WaitingFor` sequence, then renders the real
 * `DialogHost` + GamePage modal-mount gate and asserts the actionable
 * `OptionalEffectModal` appears. The class under test is "two seats
 * dispatching the same action type across a multi-stage prompt sequence".
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  GameState,
  LegalActionsResult,
  SubmitResult,
  WaitingFor,
} from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { OptionalEffectModalContent } from "../../components/modal/OptionalEffectModal.tsx";
import { DialogHost } from "../../components/modal/DialogHost.tsx";
import { dispatchAction } from "../../game/dispatch.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap, gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildPriorityWaitingFor, buildStackEntry, gameStateFactory, optionalEffectChoiceWaitingForFactory } from "../../test/factories/gameStateFactory.ts";

vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({
    src: null,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  })),
}));

// ── Engine-shaped fixtures ──────────────────────────────────────────────

const OB_NIXILIS_ID = 100;
const DECISION_SUBJECT_ID = 44;

function baseState(waitingFor: WaitingFor, stack: GameState["stack"]): GameState {
  return buildGameState({
    turn_number: 3,
    active_player: 0,
    phase: "PreCombatMain",
    players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
    priority_player: waitingFor.type === "Priority" ? waitingFor.data.player : 0,
    objects: buildObjectMap(
      buildGameObjectWithCoreTypes(["Creature"], {
        id: OB_NIXILIS_ID,
        name: "Ob Nixilis, the Fallen",
        zone: "Battlefield",
      }),
    ),
    next_object_id: 300,
    battlefield: [OB_NIXILIS_ID],
    stack,
    exile: [],
    rng_seed: 42,
    waiting_for: waitingFor,
    lands_played_this_turn: 1,
    turn_decision_controller: 0,
  });
}

const PRIORITY_P0: WaitingFor = buildPriorityWaitingFor({ data: { player: 0 } });
const PRIORITY_P1: WaitingFor = buildPriorityWaitingFor({ data: { player: 1 } });

const OPTIONAL_EFFECT_CHOICE: WaitingFor = optionalEffectChoiceWaitingForFactory
  .withData({
    player: 0,
    source_id: OB_NIXILIS_ID,
    decision_subject_id: DECISION_SUBJECT_ID,
    description: "Ob Nixilis, the Fallen — you may have target player lose 3 life.",
  })
  .build();

const TWO_TRIGGERS_ON_STACK: GameState["stack"] = [
  buildStackEntry({ id: 1 }),
  buildStackEntry({ id: 2 }),
];

const EMPTY_LEGAL: LegalActionsResult = {
  actions: [],
  autoPassRecommended: false,
};

/**
 * Scripted adapter. After the human passes priority (`PassPriority`, actor 0)
 * the engine moves to `Priority{player:1}`; after the AI passes priority
 * (`PassPriority`, actor 1) the batched Ob Nixilis trigger resolves into
 * `OptionalEffectChoice{player:0}`. `submitAction` advances the script and
 * records every (action, actor) pair the dispatch layer actually delivers —
 * so the test can prove the AI's pass was NOT dropped.
 */
function scriptedAdapter(last = baseState(OPTIONAL_EFFECT_CHOICE, TWO_TRIGGERS_ON_STACK)): {
  adapter: EngineAdapter;
  delivered: { action: GameAction; actor: number }[];
} {
  const delivered: { action: GameAction; actor: number }[] = [];
  // Indexed by how many actions have been delivered to the engine so far.
  const sequence: GameState[] = [
    baseState(PRIORITY_P0, TWO_TRIGGERS_ON_STACK), // ← initial (P0 intervening priority)
    baseState(PRIORITY_P1, TWO_TRIGGERS_ON_STACK), // ← after human PassPriority
    last, // ← after AI PassPriority
  ];
  let step = 0;

  const adapter: EngineAdapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] } as SubmitResult),
    submitAction: vi.fn(
      async (action: GameAction, actor: number): Promise<SubmitResult> => {
        delivered.push({ action, actor });
        step = Math.min(step + 1, sequence.length - 1);
        return { events: [] };
      },
    ),
    getState: vi.fn(async () => sequence[step]),
    getLegalActions: vi.fn(async () => EMPTY_LEGAL),
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => ({
      state: sequence[step],
      legalResult: EMPTY_LEGAL,
      seq: nextSnapshotSeq(),
    })),
    restoreState: vi.fn(),
    dispose: vi.fn(),
  };
  return { adapter, delivered };
}

/**
 * Mirrors the GamePage `<DialogHost>` modal-mount gate verbatim
 * (GamePage.tsx:1237-1241). Reproducing the gate keeps the test
 * discriminating — it fails for the same reason the live GamePage hangs.
 */
function GameDialogHarness() {
  const waitingFor = useGameStore((s) => s.waitingFor);
  const presentation = useGameStore(s => s.gameState?.derived?.choice_presentation);
  const objects = useGameStore((s) => s.gameState?.objects);
  const canActForWaitingState = useCanActForWaitingState();

  return (
    <DialogHost>
      {(waitingFor?.type === "OptionalEffectChoice" ||
        waitingFor?.type === "OpponentMayChoice") &&
        canActForWaitingState && (
          <OptionalEffectModalContent
            waitingFor={waitingFor}
            objects={objects}
            presentation={presentation}
            dispatch={action => dispatchAction(action, 0)}
          />
        )}
    </DialogHost>
  );
}

// ── Test ────────────────────────────────────────────────────────────────

describe("issue #459 — optional + targeted landfall trigger prompt sequence", () => {
  let delivered: { action: GameAction; actor: number }[];

  beforeEach(() => {
    const scripted = scriptedAdapter();
    delivered = scripted.delivered;
    act(() => {
      useGameStore.setState({
        gameId: "issue-459-repro",
        gameMode: "ai",
        adapter: scripted.adapter,
        gameState: baseState(PRIORITY_P0, TWO_TRIGGERS_ON_STACK),
        waitingFor: PRIORITY_P0,
        events: [],
        eventHistory: [],
        logHistory: [],
        nextLogSeq: 0,
        stateHistory: [],
        turnCheckpoints: [],
      });
      useUiStore.setState({ pendingAbilityChoice: null, enchantmentsDialogPlayer: null });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
      // Instant animations so the dispatch pipeline does not await timers.
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    });
  });

  afterEach(() => {
    cleanup();
    act(() => {
      useGameStore.setState({ gameState: null, waitingFor: null, adapter: null });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    });
  });

  it("mounts the payment after both seats pass priority", async () => {
    const { wait, view } = paymentFrame("Dawn");
    const last = baseState(wait, []);
    last.derived = { ...last.derived, choice_presentation: view } as GameState["derived"];
    const script = scriptedAdapter(last);
    useGameStore.setState({ adapter: script.adapter });
    render(<GameDialogHarness />);
    await act(async () => {
      await dispatchAction({ type: "PassPriority" }, 0);
      await dispatchAction({ type: "PassPriority" }, 1);
    });
    expect(script.delivered.map(row => row.actor)).toEqual([0, 1]);
    expect(screen.getByRole("button", { name: "Pay 2 to draw a card" })).toBeInTheDocument();
    const show = (frame: ReturnType<typeof paymentFrame>) => {
      const state = baseState(frame.wait, []);
      state.derived = { ...state.derived, choice_presentation: frame.view } as GameState["derived"];
      act(() => { useGameStore.setState({ gameState: state, waitingFor: frame.wait }); });
    };
    const plain = paymentFrame("Dawn");
    Object.assign(plain.view.question, { consequence: null });
    show(plain);
    expect(screen.getByRole("button", { name: "Pay 2" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /to draw/ })).toBeNull();
    const broken = paymentFrame("Dawn");
    Reflect.deleteProperty(broken.view.question, "consequence");
    show(broken);
    expect(screen.getByRole("button", { name: "Yes" })).toBeInTheDocument();
    expect(document.querySelector("[aria-current=step]")).toBeNull();
    act(() => { useGameStore.setState({ gameState: baseState(PRIORITY_P0, []), waitingFor: PRIORITY_P0 }); });
    expect(screen.queryByRole("dialog")).toBeNull();
    const next = paymentFrame("TitheLocal");
    next.view.interaction_id = "payment.0.2" as typeof next.view.interaction_id;
    show(next);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /create a Treasure token/ })); });
    expect(script.delivered.slice(2)).toEqual([{ actor: 0, action: { type: "DecideOptionalEffect", data: { accept: false } } }]);
  });

  it("delivers both seats' PassPriority across the intervening priority round", async () => {
    render(<GameDialogHarness />);

    // React to seat 1's committed prompt synchronously. Seat 0 still holds
    // the dispatch mutex inside commitEngineSnapshot, so the identical pass
    // must survive de-duplication and queue drain, not just two serial calls.
    await act(async () => {
      let secondPass: Promise<void> | undefined;
      const unsubscribe = useGameStore.subscribe(
        (store) => store.waitingFor,
        (prompt) => {
          if (prompt?.type === "Priority" && prompt.data.player === 1) {
            secondPass = dispatchAction({ type: "PassPriority" }, 1);
          }
        },
      );
      try {
        await dispatchAction({ type: "PassPriority" }, 0);
        await secondPass;
      } finally {
        unsubscribe();
      }
    });

    // Discriminating precondition: BOTH passes must reach the engine. On the
    // buggy `main` the AI's actor-1 pass is de-duped against the in-flight
    // actor-0 pass and silently dropped — `delivered` then has only one entry
    // and the engine never advances past `Priority{player:1}`.
    expect(delivered).toEqual([
      { action: { type: "PassPriority" }, actor: 0 },
      { action: { type: "PassPriority" }, actor: 1 },
    ]);

    // With both passes delivered the engine resolves the Ob Nixilis trigger.
    expect(useGameStore.getState().waitingFor?.type).toBe("OptionalEffectChoice");

    // The actionable modal must now be mounted — the softlock is cleared.
    expect(screen.getByRole("button", { name: /yes/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /no/i })).toBeInTheDocument();
  });

  it("routes the projected subject preview only to the acting player's view", () => {
    const source = gameObjectFactory
      .creature(3, 3)
      .legendary()
      .named("Bre of Clan Stoutarm")
      .withId(OB_NIXILIS_ID)
      .build();
    const subject = gameObjectFactory
      .creature(2, 2)
      .inExile()
      .named("Grizzly Bears")
      .withId(DECISION_SUBJECT_ID)
      .build();
    const state = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(source, subject)
      .optionalEffectChoice({
        player: 0,
        source_id: source.id,
        decision_subject_id: subject.id,
      })
      .build();

    act(() => {
      useGameStore.setState({
        gameMode: "online",
        gameState: state,
        waitingFor: state.waiting_for,
      });
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    });
    const { rerender } = render(<GameDialogHarness />);

    expect(screen.getByRole("button", { name: /yes/i })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Grizzly Bears" })).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Bre of Clan Stoutarm" })).not.toBeInTheDocument();

    act(() => {
      useMultiplayerStore.setState({ activePlayerId: 1 });
    });
    rerender(<GameDialogHarness />);

    expect(screen.queryByRole("button", { name: /yes/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Grizzly Bears" })).not.toBeInTheDocument();
  });
});

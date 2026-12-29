import { readFileSync } from "node:fs";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameObject, GameState, SubmitResult, WaitingFor } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import type {
  InteractionChoiceId,
  InteractionId,
  ViewerInteraction,
} from "../../../adapter/generated/interaction";
import { PHASING_SWEEP_MS, usePhasingCues } from "../../../animation/phasingCues.ts";
import { dispatchAction, dispatchInteraction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { AttachmentFan } from "../AttachmentFan.tsx";

/**
 * `AttachmentFan` mode 2 — the fan as a reachability surface for an attached
 * permanent's OWN legal actions (plan §6.9). Rows V1–V12.
 *
 * Membership is NOT tested here beyond "the fan renders exactly what the engine
 * published", because it is no longer this component's decision:
 * `crates/engine/tests/integration/interaction_contract.rs` owns the subtree
 * walk, its order and its both-direction validation.
 *
 * THE BUG THIS MODULE COVERS: with Kilo (401) enchanted by Freed from the Real
 * (408), the engine published `legalActionsByObject["408"] = [#0, #1]` and the
 * fan was inert — no ring, and clicking Freed did nothing. Before this change
 * the fan had exactly one source (an open interaction's projection), so a
 * populated bucket with no prompt open reached nothing.
 *
 * ---------------------------------------------------------------------------
 * EVIDENCE-LABEL CONVENTION (plan §7.2, binding on this module).
 * Every comment in this file that carries a mutant/coverage claim is tagged,
 * and the tag says what KIND of statement it is — an in-file label is
 * otherwise ambiguous between an instruction and a report:
 *
 *   MEASURED   a PAST-TENSE REPORT: this PR ran that arm and the quoted line
 *              is the failing assertion it produced.
 *   QUOTED     a past-tense report copied verbatim from a named harness log.
 *   POINTER    names a sweep row / mutant id whose measurement lives in the
 *              plan's evidence logs, not here.
 *   PAIR-ONLY / DROP-ONLY   the row carries ONE side by construction (§7.1)
 *              and is counted as coverage for that side only.
 *
 * An untagged comment is prose and is evidence for nothing.
 *
 * NAMED UNMEASURED ANCHOR IN THIS FILE: none. Every row below carries at least
 * one measured side; the rows that carry only one are labelled above.
 * ---------------------------------------------------------------------------
 */

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchInteraction: vi.fn(),
}));

const actualDispatch = await vi.importActual<{ dispatchInteraction: typeof dispatchInteraction }>(
  "../../../game/dispatch.ts",
);

// Deliberately NOT re-emitting the object name: `FanCard` owns the
// `aria-label`, so a mock that also emitted it would label every card twice and
// silently break the per-card queries below.
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => <div data-card-image={cardName} />,
}));

const HOST_ID = 401;
const FREED_ID = 408;
const BOOTS_ID = 409;

/** Freed from the Real — `{U}: Tap enchanted creature.` / `{U}: Untap …`. */
const FREED_TAP: GameAction = {
  type: "ActivateAbility",
  data: { source_id: FREED_ID, ability_index: 0 },
};
const FREED_UNTAP: GameAction = {
  type: "ActivateAbility",
  data: { source_id: FREED_ID, ability_index: 1 },
};

function makeObject(overrides: Partial<GameObject>): GameObject {
  return buildGameObject({
    zone: "Battlefield",
    owner: 0,
    controller: 0,
    entered_battlefield_turn: null,
    ...overrides,
  });
}

function makeState(options: {
  attachments?: number[];
  freedAbilities?: unknown[];
  freedOverrides?: Partial<GameObject>;
  players?: GameState["players"];
} = {}): GameState {
  const attachments = options.attachments ?? [FREED_ID];
  const host = makeObject({
    id: HOST_ID,
    card_id: 4010,
    name: "Kilo, Apogee Mind",
    attachments,
    card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Robot"] },
  });
  const freed = makeObject({
    id: FREED_ID,
    card_id: 4080,
    name: "Freed from the Real",
    attached_to: { type: "Object", data: HOST_ID },
    card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    abilities: (options.freedAbilities ?? [
      { effect: { type: "Tap" } },
      { effect: { type: "Untap" } },
    ]) as GameObject["abilities"],
    ...options.freedOverrides,
  });
  const boots = makeObject({
    id: BOOTS_ID,
    card_id: 4090,
    name: "Swiftfoot Boots",
    attached_to: { type: "Object", data: HOST_ID },
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
  });

  return buildGameState({
    players: options.players ?? buildPlayers([0, 1]),
    objects: buildObjectMap(host, freed, boots),
    battlefield: [HOST_ID, FREED_ID, BOOTS_ID],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
}

function seed(options: {
  legalActionsByObject?: Record<string, GameAction[]>;
  waitingFor?: WaitingFor;
  attachments?: number[];
  freedAbilities?: unknown[];
  freedOverrides?: Partial<GameObject>;
  players?: GameState["players"];
  viewerInteraction?: ViewerInteraction | null;
} = {}) {
  const attachments = options.attachments ?? [FREED_ID];
  const gameState = makeState({
    attachments,
    freedAbilities: options.freedAbilities,
    freedOverrides: options.freedOverrides,
    players: options.players,
  });
  const waitingFor = options.waitingFor ?? gameState.waiting_for;
  gameState.waiting_for = waitingFor;
  useGameStore.setState({
    gameMode: "local",
    gameState,
    waitingFor,
    legalActions: [],
    legalActionsByObject: options.legalActionsByObject ?? {},
    // Membership comes from the engine on every projection, prompt or not, so
    // the default fixture publishes it with no pick attached. Passing `null`
    // explicitly models a projection that never arrived.
    viewerInteraction:
      options.viewerInteraction === undefined ? projection(attachments) : options.viewerInteraction,
  });
  useUiStore.setState({ attachmentFanHostId: HOST_ID, pendingAbilityChoice: null });
  return render(<AttachmentFan />);
}

/** The rendered fan card for one object, by the `aria-label` `FanCard` owns. */
function fanCard(name: string): HTMLElement {
  const fan = document.querySelector("[data-attachment-fan]");
  expect(fan).not.toBeNull();
  const card = fan?.querySelector(`[aria-label="${name}"]`);
  expect(card).not.toBeNull();
  return card as HTMLElement;
}

/** Cyan ring + `cursor-pointer` is `FanCard`'s rendering of `selectable`. */
function isSelectable(name: string): boolean {
  const card = fanCard(name);
  const ringed = card.querySelector(".ring-cyan-400") != null;
  const pointer = card.className.includes("cursor-pointer");
  // The two must agree — they are two renderings of one prop, so a disagreement
  // means the query, not the component, is wrong.
  expect(ringed).toBe(pointer);
  return ringed;
}

/**
 * An engine-shaped projection for this fixture's host.
 *
 * `members` is what the engine publishes as attached — the whole subtree, in
 * its order — and `published` the subset it ALSO published a one-step pick for.
 * The two lists differ on purpose: the engine publishes a fan per direct host
 * and only for a child with exactly one legal choice, so a member without a
 * pick is the normal case, not an edge case.
 */
function projection(
  members: number[],
  options: { published?: number[]; canSubmit?: boolean } = {},
): ViewerInteraction {
  const published = options.published ?? [];
  const interactionId = "fan-interaction" as InteractionId;
  const choiceId = (objectId: number) => `fan-${objectId}` as InteractionChoiceId;
  const submission = (objectId: number) => ({
    interactionId,
    response: { type: "choose" as const, data: { choiceId: choiceId(objectId) } },
  });
  return {
    waitingForKind: { simultaneous: null, terminal: false, code: "choose" },
    authorizedSubmitters: [0],
    canSubmit: options.canSubmit ?? true,
    autoPassRecommended: false,
    opportunities: published.length === 0 ? [] : [{
      interactionId,
      response: {
        type: "exactChoices",
        data: {
          choices: published.map((objectId) => ({
            id: choiceId(objectId),
            status: { type: "available" as const },
            surfaces: [],
          })),
        },
      },
      surfaces: [],
      progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: false },
    }],
    attachmentFans: published.length === 0 ? {} : {
      [HOST_ID]: {
        hostId: HOST_ID,
        children: published.map((objectId) => ({ objectId, submission: submission(objectId) })),
      },
    },
    attachmentViews: {
      [HOST_ID]: {
        hostId: HOST_ID,
        cards: members.map((objectId) => ({
          objectId,
          submission: published.includes(objectId) ? submission(objectId) : null,
        })),
      },
    },
    availability: { type: "inputRequired" },
  } as ViewerInteraction;
}

describe("AttachmentFan phasing", () => {
  const style = document.createElement("style");
  beforeEach(() => {
    style.textContent = readFileSync("src/components/board/phasingDecoration.css", "utf8");
    document.head.append(style);
  });
  afterEach(() => {
    cleanup();
    style.remove();
    usePhasingCues.setState(new Map(), true);
    useUiStore.setState({ attachmentFanHostId: null });
  });

  function phase(direction: "out" | "in", startedAt: number | null) {
    const gameState = useGameStore.getState().gameState!;
    const objects = { ...gameState.objects };
    const ids = [HOST_ID, FREED_ID];
    for (const id of ids) {
      objects[id] = { ...objects[id], phase_status: direction === "out"
        ? { status: "PhasedOut", cause: id === HOST_ID ? "Directly" : "Indirectly" }
        : { status: "PhasedIn" } };
    }
    act(() => {
      useGameStore.setState({ gameState: { ...gameState, objects } });
      usePhasingCues.setState(new Map(ids.map((id) => [id, {
        seq: 1, direction, incarnation: objects[id].incarnation ?? 0, startedAt, durationMs: PHASING_SWEEP_MS,
      }])), true);
    });
  }

  it.each(["out", "in"] as const)("sweeps the host and Aura together on phase-%s", (direction) => {
    seed();
    const cards = [fanCard("Kilo, Apogee Mind"), fanCard("Freed from the Real")];
    phase(direction, null);
    for (const card of cards) {
      expect(!!card.querySelector("[data-phased-out]")).toBe(direction === "in");
    }
    phase(direction, performance.now());
    for (const card of cards) {
      expect(card).not.toHaveAttribute("data-permanent-card");
      const sweep = card.querySelector(`[data-phasing-sweep="${direction}"]`)!;
      expect(getComputedStyle(sweep).animationName).toBe("permanent-phasing-sweep");
      expect(card.querySelector("[data-phased-out]")).toBeNull();
    }
    act(() => usePhasingCues.setState(new Map(), true));
    for (const card of cards) {
      expect(!!card.querySelector("[data-phased-out]")).toBe(direction === "out");
    }
  });

  it("dismisses mid-sweep without cancelling the board's cues", () => {
    seed();
    phase("out", performance.now() - PHASING_SWEEP_MS / 2);
    const cues = usePhasingCues.getState();
    const sweep = fanCard("Freed from the Real").querySelector("[data-phasing-sweep]");
    expect(sweep).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(sweep).not.toBeInTheDocument();
    expect(usePhasingCues.getState()).toBe(cues);
  });
});

describe("AttachmentFan mode 2 — the permanent's own legal actions", () => {
  beforeEach(() => {
    vi.mocked(dispatchAction).mockReset();
    vi.mocked(dispatchAction).mockResolvedValue(undefined);
    vi.mocked(dispatchInteraction).mockReset();
    vi.mocked(dispatchInteraction).mockResolvedValue({ status: "applied" });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ attachmentFanHostId: null, pendingAbilityChoice: null });
  });

  // V1 — THE USER'S BUG. Both abilities reach the chooser, in engine order, and
  // the fan is closed FIRST so the modal it opens is neither painted over nor
  // click-swallowed by the fan's `fixed inset-0 z-[120]` backdrop.
  //
  // MEASURED (drop side, whole-change): this row on the un-patched tree reports
  //   `AssertionError: expected null to deeply equal { objectId: 408, actions: [ …(2) }`
  // MEASURED (always side): with `canActivate` forced constant-true and the
  //   `id !== host.id` host invariant dropped, the V5 host arm below flips.
  it("opens the ability chooser with both of the Aura's abilities and closes the fan first", () => {
    seed({ legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP, FREED_UNTAP] } });

    expect(isSelectable("Freed from the Real")).toBe(true);
    fireEvent.click(fanCard("Freed from the Real"));

    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: FREED_ID,
      actions: [FREED_TAP, FREED_UNTAP],
    });
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("identifies fanned cards for contextual errors", () => {
    seed({ legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP] } });

    expect(fanCard("Freed from the Real")).toHaveAttribute("data-object-id", String(FREED_ID));
  });

  // V2 — a lone benign action auto-dispatches rather than opening a one-option
  // modal. PAIR-ONLY (§7.1): POINTER sweep row `C4 lone benign ability`; its
  // always-side mutant is `alwaysChoose`.
  it("auto-dispatches a lone benign ability instead of opening a one-option modal", () => {
    seed({ legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP] } });

    fireEvent.click(fanCard("Freed from the Real"));

    expect(dispatchAction).toHaveBeenCalledTimes(1);
    expect(dispatchAction).toHaveBeenCalledWith(FREED_TAP);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
  });

  // V3 (#506) — a lone card-consuming ability must NOT auto-fire from the fan.
  // POINTER: sweep row `C3 lone consumes_source`, mutant `noGate506`; the
  // always side is `alwaysDispatch`. The fan delegates the decision rather than
  // re-implementing it, which is the whole point of the shared authority.
  it("routes a lone card-consuming ability through the modal, never auto-firing it", () => {
    seed({
      legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP] },
      freedAbilities: [{ effect: { type: "Tap" }, consumes_source: true }],
    });

    fireEvent.click(fanCard("Freed from the Real"));

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: FREED_ID,
      actions: [FREED_TAP],
    });
  });

  // V4 — the timing gate. The bucket is populated exactly as in V1, but the
  // engine is not at Priority, so the fan must offer nothing at all.
  // POINTER: `REV5SWEEP[V4 DeclareBlockers canAct=T] act=[] mana=[]` versus
  // `REV5SWEEP[V4 Priority canAct=T] act=[408] mana=[]` — the same bucket, the
  // two timing arms.
  it("offers nothing at DeclareBlockers even though the bucket is populated", () => {
    seed({
      legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP, FREED_UNTAP] },
      waitingFor: {
        type: "DeclareBlockers",
        data: { player: 0, valid_blocker_ids: [], valid_block_targets: {} },
      },
    });

    expect(isSelectable("Freed from the Real")).toBe(false);
    fireEvent.click(fanCard("Freed from the Real"));

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    // Still open: an inert click must not dismiss the fan either.
    expect(useUiStore.getState().attachmentFanHostId).toBe(HOST_ID);
  });

  // V5 — the host invariant. The fan is opened FROM the host, so the host card
  // is the fan's anchor and never one of its picks, even when the engine
  // publishes actions for the host too. Assertion order: host first, then
  // attachment — the attachment assert is the control proving the fixture is
  // live rather than uniformly inert.
  //
  // MEASURED (drop side): dropping `id !== host.id` from `selectable` flips the
  //   host assert to `AssertionError: expected true to be false`.
  it("never makes the host itself a pick, while its attachment stays one", () => {
    seed({
      legalActionsByObject: {
        [String(HOST_ID)]: [{ type: "ActivateAbility", data: { source_id: HOST_ID, ability_index: 0 } }],
        [String(FREED_ID)]: [FREED_TAP, FREED_UNTAP],
      },
    });

    expect(isSelectable("Kilo, Apogee Mind")).toBe(false);
    expect(isSelectable("Freed from the Real")).toBe(true);

    fireEvent.click(fanCard("Kilo, Apogee Mind"));
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  // V7 — the ring is per-object, not per-fan. One attachment has a bucket and
  // the other does not, so exactly one lights up.
  // QUOTED (`.review3r2-probe1.log:115`):
  //   `A6 FIX freed=true boots=false host=false | MUTANT(drop priority arm)
  //    freed=false boots=false | MUTANT(always) freed=true boots=true`
  it("rings only the attachment the engine published actions for", () => {
    seed({
      attachments: [FREED_ID, BOOTS_ID],
      legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP, FREED_UNTAP] },
    });

    expect(isSelectable("Freed from the Real")).toBe(true);
    expect(isSelectable("Swiftfoot Boots")).toBe(false);
    expect(isSelectable("Kilo, Apogee Mind")).toBe(false);

    fireEvent.click(fanCard("Swiftfoot Boots"));
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  // V8 — mode 1 is byte-unchanged: with an interaction open the fan forwards
  // the engine's opaque submission and nothing else. PAIR-ONLY (§7.1): this row
  // claims the change altered NOTHING on its fixture, so no drop-the-fix mutant
  // can be visible on it by construction, and it is counted as always-side
  // coverage only. Its drop-side partner is V9.
  it("still forwards the engine's own submission when an interaction owns the prompt", () => {
    seed({
      legalActionsByObject: {},
      viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }),
    });

    fireEvent.click(fanCard("Freed from the Real"));

    expect(dispatchInteraction).toHaveBeenCalledTimes(1);
    expect(dispatchInteraction).toHaveBeenCalledWith({
      interactionId: "fan-interaction",
      response: { type: "choose", data: { choiceId: "fan-408" } },
    });
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("closes the fan after an applied interaction reply", async () => {
    seed({ viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }) });

    fireEvent.click(fanCard("Freed from the Real"));
    expect(dispatchInteraction).toHaveBeenCalledOnce();
    await act(async () => {
      await vi.mocked(dispatchInteraction).mock.results[0]?.value;
    });

    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    expect(document.querySelector("[data-attachment-fan]")).toBeNull();
  });

  it("keeps a replacement fan open when the old interaction reply is discarded", async () => {
    let settleOldReply!: (outcome: Awaited<ReturnType<typeof dispatchInteraction>>) => void;
    vi.mocked(dispatchInteraction).mockImplementationOnce(
      () => new Promise((resolve) => {
        settleOldReply = resolve;
      }),
    );
    seed({ viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }) });

    fireEvent.click(fanCard("Freed from the Real"));
    expect(dispatchInteraction).toHaveBeenCalledOnce();

    act(() => {
      useUiStore.setState({ attachmentFanHostId: null });
    });
    expect(document.querySelector("[data-attachment-fan]")).toBeNull();

    act(() => {
      useGameStore.setState({
        gameState: makeState({ attachments: [BOOTS_ID] }),
        viewerInteraction: projection([BOOTS_ID], { published: [BOOTS_ID] }),
      });
      useUiStore.setState({ attachmentFanHostId: HOST_ID });
    });
    expect(isSelectable("Swiftfoot Boots")).toBe(true);

    await act(async () => {
      settleOldReply({ status: "stale" });
    });

    expect(useUiStore.getState().attachmentFanHostId).toBe(HOST_ID);
    expect(isSelectable("Swiftfoot Boots")).toBe(true);
  });

  it.each([
    ["stale", undefined],
    ["stale", "advanced"],
    ["applied", undefined],
    ["applied", "advanced"],
  ] as const)(
    "reports a %s same-session snapshot (delivery %s) through the real dispatcher and preserves the fan contract",
    async (status, delivery) => {
      useGameStore.getState().reset();
      vi.mocked(dispatchInteraction).mockImplementation(actualDispatch.dispatchInteraction);
      const oldSnapshot: EngineSnapshot = {
        state: makeState(),
        legalResult: buildLegalActionsResult({
          viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }),
        }),
        seq: nextSnapshotSeq(),
      };
      const result: SubmitResult = {
        ...(delivery ? { delivery } : {}),
        events: [{ type: "LifeChanged", data: { player_id: 0, amount: 1 } }],
        log_entries: [{
          seq: 99,
          turn: 1,
          phase: "PreCombatMain",
          category: "Life",
          segments: [{ type: "Text", value: "Interaction completed" }],
        }],
      };
      let releaseSnapshot!: (snapshot: EngineSnapshot) => void;
      const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>(
        () => new Promise((resolve) => {
          releaseSnapshot = resolve;
        }),
      );
      const submitInteraction = vi.fn<NonNullable<EngineAdapter["submitInteraction"]>>()
        .mockResolvedValue(result);
      const adapter = buildEngineAdapterMock(oldSnapshot.state, { submitInteraction, getSnapshot });
      setGameStoreForTest({ adapter });
      seed({ viewerInteraction: oldSnapshot.legalResult.viewerInteraction });
      const generation = useGameStore.getState().gameSessionGeneration;

      fireEvent.click(screen.getByLabelText("Freed from the Real"));
      await act(async () => {
        await Promise.resolve();
      });
      expect(submitInteraction).toHaveBeenCalledWith({
        interactionId: "fan-interaction",
        response: { type: "choose", data: { choiceId: "fan-408" } },
      }, 0);
      expect(getSnapshot).toHaveBeenCalledOnce();
      expect(dispatchInteraction).toHaveBeenCalledOnce();

      const newerSnapshot: EngineSnapshot = {
        state: makeState({ attachments: [BOOTS_ID] }),
        legalResult: buildLegalActionsResult({
          viewerInteraction: projection([BOOTS_ID], { published: [BOOTS_ID] }),
        }),
        seq: nextSnapshotSeq(),
      };
      act(() => {
        expect(useGameStore.getState().commitEngineSnapshot(newerSnapshot)).toBe(true);
        useUiStore.getState().setAttachmentFanHost(HOST_ID);
      });
      expect(screen.getByLabelText("Swiftfoot Boots")).toBeInTheDocument();
      expect(useGameStore.getState().adapter).toBe(adapter);
      expect(useGameStore.getState().gameSessionGeneration).toBe(generation);

      const reply = status === "stale"
        ? oldSnapshot
        : { ...newerSnapshot, seq: nextSnapshotSeq() };
      await act(async () => {
        releaseSnapshot(reply);
        await expect(vi.mocked(dispatchInteraction).mock.results[0]?.value)
          .resolves.toEqual({ status });
      });

      expect(useGameStore.getState().gameState).toEqual(newerSnapshot.state);
      expect(useGameStore.getState().lastCommittedSeq)
        .toBe(status === "stale" ? newerSnapshot.seq : reply.seq);
      expect(useGameStore.getState().adapter).toBe(adapter);
      expect(useGameStore.getState().gameSessionGeneration).toBe(generation);
      expect(useGameStore.getState().events).toEqual(result.events);
      expect(useGameStore.getState().eventHistory).toEqual(result.events);
      expect(useGameStore.getState().logHistory.filter((entry) => entry.category !== "Debug"))
        .toEqual([{ ...result.log_entries![0], seq: 0 }]);

      if (status === "stale") {
        expect(useUiStore.getState().attachmentFanHostId).toBe(HOST_ID);
        expect(screen.getByLabelText("Swiftfoot Boots")).toBeInTheDocument();
      } else {
        expect(useUiStore.getState().attachmentFanHostId).toBeNull();
        await waitFor(() =>
          expect(screen.queryByLabelText("Swiftfoot Boots")).not.toBeInTheDocument(),
        );
      }
    },
  );

  it("leaves the fan open when the centralized interaction dispatcher rejects", async () => {
    const rejection = new Error("Engine error: invalid attachment choice");
    vi.mocked(dispatchInteraction).mockRejectedValue(rejection);
    seed({
      legalActionsByObject: {},
      viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }),
    });

    fireEvent.click(fanCard("Freed from the Real"));
    await expect(vi.mocked(dispatchInteraction).mock.results[0]?.value).rejects.toBe(rejection);
    await Promise.resolve();

    expect(useUiStore.getState().attachmentFanHostId).toBe(HOST_ID);
    expect(document.querySelector("[data-attachment-fan]")).not.toBeNull();
  });

  // V9 — MULTI-AUTHORITY HOSTILE FIXTURE. Both sources are live at once: an
  // interaction owns the prompt AND the same object has a populated bucket.
  // Exactly one authority may win, and it must be the engine's prompt.
  // Assertion order: interaction count, then action count, then the store.
  // QUOTED: `PD1[interaction + populated bucket] dispatchInteraction calls: 1,
  //          dispatchAction calls: 0, pending=null`
  // MEASURED (drop side): removing mode 1's early `return` makes mode 2 also
  //   fire, flipping `expected "spy" to not be called at all, but it was called
  //   1 times`.
  it("lets the engine interaction win when a prompt and a bucket are both live", () => {
    seed({
      legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP, FREED_UNTAP] },
      viewerInteraction: projection([FREED_ID], { published: [FREED_ID] }),
    });

    fireEvent.click(fanCard("Freed from the Real"));

    expect(dispatchInteraction).toHaveBeenCalledTimes(1);
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  // V10 — THE SECOND USER-VISIBLE BUG. The engine published a pick for the Boots
  // and none for the Aura; both are still attached, so both are still in the fan.
  // The old fan read the published list as its membership list and the Aura
  // vanished from the only surface that shows attached cards.
  //
  // MEASURED (drop side): rebuilding `cardIds` from the published picks only
  //   reports `AssertionError: expected null not to be null` on the Aura's card.
  it("lists an attachment the engine published no pick for, beside one it did", () => {
    seed({
      attachments: [FREED_ID, BOOTS_ID],
      viewerInteraction: projection([FREED_ID, BOOTS_ID], { published: [BOOTS_ID] }),
    });

    expect(fanCard("Freed from the Real")).not.toBeNull();
    expect(isSelectable("Swiftfoot Boots")).toBe(true);
    expect(isSelectable("Freed from the Real")).toBe(false);

    fireEvent.click(fanCard("Swiftfoot Boots"));
    expect(dispatchInteraction).toHaveBeenCalledTimes(1);
  });

  // V11 — a published pick the viewer may not submit is not offered. The click
  // path already refused it (`canSubmit`), so lighting it up promised an action
  // that could not happen.
  //
  // MEASURED (always side): dropping `canSubmit` from `selectable` flips the
  //   first assert to `AssertionError: expected true to be false`.
  it("offers nothing while the viewer may not submit", () => {
    seed({
      viewerInteraction: projection([FREED_ID], { published: [FREED_ID], canSubmit: false }),
    });

    expect(isSelectable("Freed from the Real")).toBe(false);
    fireEvent.click(fanCard("Freed from the Real"));
    expect(dispatchInteraction).not.toHaveBeenCalled();
  });

  // V12 — no projection, no fan. The membership authority is the engine's alone:
  // with nothing published there is nothing to show, and the display must NOT
  // fall back to walking `attachments` itself (CLAUDE.md: the frontend is a
  // display layer). The host is attached-to in the fixture, so a fallback would
  // be plainly visible here.
  it("shows no fan at all when the engine published no membership", () => {
    seed({ attachments: [FREED_ID, BOOTS_ID], viewerInteraction: null });

    expect(document.querySelector("[data-attachment-fan]")).toBeNull();
  });
});

describe("AttachmentFan activation confirmation", () => {
  beforeEach(() => {
    vi.mocked(dispatchAction).mockReset();
    vi.mocked(dispatchAction).mockResolvedValue(undefined);
    usePreferencesStore.setState({ confirmActivations: false });
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.setState({ confirmActivations: false });
    useUiStore.setState({ attachmentFanHostId: null, pendingAbilityChoice: null });
  });

  it.each([false, true])("routes Ocular Halo with confirmation %s and closes the fan", (confirmActivations) => {
    usePreferencesStore.setState({ confirmActivations });
    const affected = {
      type: "Typed", type_filters: ["Creature"], controller: null,
      properties: [{ type: "EnchantedBy" }],
    };
    seed({
      players: buildPlayers([{
        id: 0, mana_pool: { mana: [
          { color: "White", source_id: 1, pip_id: 1, snow: false, restrictions: [] },
        ] },
      }, 1]),
      freedOverrides: {
        name: "Ocular Halo",
        mana_cost: { type: "Cost", shards: ["Blue"], generic: 3 },
        color: ["Blue"], base_color: ["Blue"],
        keywords: [{ Enchant: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] } }],
        abilities: [{
          kind: "Activated",
          cost: { type: "Mana", cost: { type: "Cost", shards: ["White"], generic: 0 } },
          description: "{W}: Enchanted creature gains vigilance until end of turn.",
          effect: {
            type: "GenericEffect", duration: "UntilEndOfTurn", target: null,
            static_abilities: [{
              mode: "Continuous", affected, modifications: [{ type: "AddKeyword", keyword: "Vigilance" }],
              description: "gain vigilance",
            }],
          },
        }],
        static_definitions: [{
          mode: "Continuous", affected,
          modifications: [{
            type: "GrantAbility", definition: {
              kind: "Activated", cost: { type: "Tap" }, description: "{T}: Draw a card.",
              effect: { type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" } },
            },
          }],
          description: 'Enchanted creature has "{T}: Draw a card."',
        }],
      },
      legalActionsByObject: { [String(FREED_ID)]: [FREED_TAP] },
    });

    fireEvent.click(fanCard("Ocular Halo"));

    expect(document.querySelector("[data-attachment-fan]")).toBeNull();
    if (confirmActivations) {
      expect(dispatchAction).not.toHaveBeenCalled();
      expect(useUiStore.getState().pendingAbilityChoice).toEqual({
        objectId: FREED_ID, actions: [FREED_TAP],
      });
    } else {
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(FREED_TAP);
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    }
  });
});

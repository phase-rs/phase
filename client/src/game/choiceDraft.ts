import { useEffect, useMemo } from "react";

import { getSharedAdapter } from "../adapter/wasm-adapter";
import type { ObjectId, WaitingFor } from "../adapter/types";
import type { ViewerInteraction } from "../adapter/generated/interaction";
import { getCanActForWaitingState, useCanActForWaitingState } from "../hooks/usePlayerId";
import { useGameStore } from "../stores/gameStore";
import { useUiStore, type BlockerAssignments } from "../stores/uiStore";
import { blockGroupLimit, type BlockRooms } from "../utils/combat";

/**
 * The blocker draft: the player's staged blocker -> attacker edges, held against
 * the engine's offered room for the live `DeclareBlockers` prompt.
 *
 * The engine owns the arithmetic (`combat.rs::block_draft_rooms`, reached through
 * the local `blockDraftRooms` query); this module only asks it once per offer and
 * refuses any edit the rooms do not grant. A missing row means no additions, never
 * an unlimited grant. The engine still validates the final declaration.
 */

export type BlockPrompt = Extract<WaitingFor, { type: "DeclareBlockers" }>;
export type { BlockRooms };

export interface BlockOffer {
  /** Identity of what the rooms answer: session, prompt contents and who may act. */
  key: string;
  prompt: BlockPrompt;
  rooms: BlockRooms;
}

export interface BlockDraft {
  /** The bound offer, or null while the worker has not answered for the live
   *  prompt, after the prompt, undo state or acting seat moved on, or when this
   *  seat cannot act. No edit is possible without one. */
  offer: BlockOffer | null;
  assignments: BlockerAssignments;
  canAct: boolean;
}

const EMPTY: BlockerAssignments = new Map();

function stableJson(value: unknown): string {
  return JSON.stringify(value, (_key, inner: unknown) => {
    if (inner === null || typeof inner !== "object" || Array.isArray(inner)) return inner;
    return Object.fromEntries(
      Object.entries(inner as Record<string, unknown>).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
    );
  });
}

const promptJson = new WeakMap<object, string>();

/**
 * Key an offer by what the rooms depend on, not by object identity: every state
 * commit replaces `waitingFor` and `viewerInteraction` with equal copies, and the
 * player's half-staged blocks must survive those. A new session, a changed prompt
 * (offered targets, capacities, constraints) or a different acting seat is a new key.
 */
export function blockOfferKey(
  prompt: BlockPrompt,
  generation: number,
  viewer: ViewerInteraction | null,
): string {
  let body = promptJson.get(prompt);
  if (body === undefined) {
    body = stableJson(prompt.data);
    promptJson.set(prompt, body);
  }
  const submitters = viewer ? `${viewer.canSubmit}:${viewer.authorizedSubmitters?.join(",") ?? ""}` : "-";
  return `${generation}|${submitters}|${body}`;
}

function liveKey(): string | null {
  const game = useGameStore.getState();
  return game.waitingFor?.type === "DeclareBlockers"
    ? blockOfferKey(game.waitingFor, game.gameSessionGeneration, game.viewerInteraction)
    : null;
}

export function useBlockDraft(): BlockDraft {
  const prompt = useGameStore((s) => s.waitingFor);
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const viewer = useGameStore((s) => s.viewerInteraction);
  const undo = useGameStore((s) => s.pendingUndoId);
  const canAct = useCanActForWaitingState();
  const binding = useUiStore((s) => s.blockOffer);
  const key = useMemo(
    () => (prompt?.type === "DeclareBlockers" ? blockOfferKey(prompt, generation, viewer) : null),
    [prompt, generation, viewer],
  );
  const offer = binding !== null && binding.key === key && undo === null && canAct ? binding : null;
  const assignments = useUiStore((s) => (offer ? s.blockerAssignments : EMPTY));
  return { offer, assignments, canAct };
}

const RETRY_DELAYS_MS = [400, 1500, 4000];

/**
 * One local worker query per offer, never per hover or drop. A rejected query is
 * retried with a capped backoff for as long as the prompt stays live, so a worker
 * that recovers later opens the draft; meanwhile "Block with none" still submits
 * (the engine accepts any legal declaration).
 *
 * The effect depends on the offer key, not on object identity, so the equal
 * copies every commit installs neither restart an in-flight query nor wipe the
 * staged blocks. The staging is dropped only when the prompt is gone; a seat that
 * momentarily cannot act just hides the offer (see {@link useBlockDraft}).
 */
export function usePrepareBlockOffer(enabled: boolean) {
  const prompt = useGameStore((s) => s.waitingFor);
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const viewer = useGameStore((s) => s.viewerInteraction);
  const key = prompt?.type === "DeclareBlockers" ? blockOfferKey(prompt, generation, viewer) : null;
  useEffect(() => {
    if (key === null) {
      // Clicks held for a prompt that is over must never replay into a later, equal one (an undo back to it).
      resetBlockClickQueue();
      if (useUiStore.getState().blockOffer) {
        useUiStore.setState({ blockOffer: null, blockerAssignments: new Map(), pendingBlocker: null });
      }
      return;
    }
    const live = useGameStore.getState().waitingFor;
    if (!enabled || live?.type !== "DeclareBlockers" || liveKey() !== key) return;
    if (useUiStore.getState().blockOffer?.key === key) return;

    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const capacities = live.data.block_capacities ?? {};
    const candidates = Object.fromEntries(
      Object.entries(live.data.valid_block_targets).map(([id, targets]) => [id, targets.length]),
    );
    const prepare = (attempt: number) => {
      getSharedAdapter()
        .query("blockDraftRooms", capacities, candidates)
        .then((rooms) => {
          // The prompt, session or acting seat may have moved on while the worker ran.
          if (cancelled || liveKey() !== key) return;
          if (useUiStore.getState().blockOffer?.key === key) return;
          const offer: BlockOffer = { key, prompt: live, rooms };
          useUiStore.setState({ blockOffer: offer, blockerAssignments: new Map(), pendingBlocker: null });
          drainQueuedBlockClicks(offer);
        })
        .catch((error: unknown) => {
          if (cancelled) return;
          if (attempt === RETRY_DELAYS_MS.length) console.error("Block draft rooms unavailable", error);
          const delay = RETRY_DELAYS_MS[Math.min(attempt, RETRY_DELAYS_MS.length - 1)];
          retry = setTimeout(() => prepare(attempt + 1), delay);
        });
    };
    prepare(0);
    return () => {
      cancelled = true;
      if (retry !== undefined) clearTimeout(retry);
    };
  }, [key, enabled]);
}

function offeredTargets(offer: BlockOffer | null, blocker: ObjectId): readonly ObjectId[] | undefined {
  return offer?.prompt.data.valid_blocker_ids.includes(blocker)
    ? offer.prompt.data.valid_block_targets[blocker]
    : undefined;
}

/** Whether `blocker` can be picked to edit: it already holds an edge, or the
 *  engine offers it room for at least one. */
export function canPickBlocker(offer: BlockOffer | null, assignments: BlockerAssignments, blocker: ObjectId): boolean {
  if (!offer) return false;
  if (assignments.has(blocker)) return true;
  return blockGroupLimit(offer.rooms, blocker, 0, offeredTargets(offer, blocker)?.length ?? 0) > 0;
}

/** The attackers a click for `blocker` can change: its held edges (removable) and,
 *  while the engine offers room, the attackers it may be added to. */
export function blockEditTargets(
  offer: BlockOffer | null,
  assignments: BlockerAssignments,
  blocker: ObjectId,
): Iterable<ObjectId> {
  const held = assignments.get(blocker);
  const targets = offeredTargets(offer, blocker);
  if (!targets || !blockGroupLimit(offer?.rooms, blocker, held?.size ?? 0, targets.length)) return held ?? [];
  return held?.size ? new Set([...held, ...targets]) : targets;
}

export function canToggleBlock(
  offer: BlockOffer | null,
  assignments: BlockerAssignments,
  blocker: ObjectId,
  attacker: ObjectId,
): boolean {
  const held = assignments.get(blocker);
  return (
    !!offer &&
    (held?.has(attacker) === true ||
      (blockGroupLimit(offer.rooms, blocker, held?.size ?? 0, 1) > 0 &&
        offeredTargets(offer, blocker)?.includes(attacker) === true))
  );
}

/** Whether `offer` is still the live offer for this seat to edit or submit right
 *  now, read from the stores (not from a render's closure). */
export function isLiveBlockOffer(offer: BlockOffer | null): offer is BlockOffer {
  if (offer === null) return false;
  const ui = useUiStore.getState();
  return (
    ui.blockOffer === offer &&
    ui.combatMode === "blockers" &&
    offer.key === liveKey() &&
    useGameStore.getState().pendingUndoId === null &&
    getCanActForWaitingState()
  );
}

/**
 * The last check before submitting: the live offer is still bound and every
 * staged edge was offered and fits the blocker's room. The guarded mutators keep
 * this true; it holds the line if a later writer (a drag path) forgets to.
 */
export function canSubmitBlockDraft(offer: BlockOffer | null, assignments: BlockerAssignments): boolean {
  if (!isLiveBlockOffer(offer)) return false;
  for (const [blocker, held] of assignments) {
    const offered = offeredTargets(offer, blocker);
    if (held.size > blockGroupLimit(offer.rooms, blocker, 0, held.size)) return false;
    for (const attacker of held) if (!offered?.includes(attacker)) return false;
  }
  return true;
}

/**
 * Atomically replace the direct edges of one blocker that lie within `members`
 * with `selected`. Refused (false, nothing changed) unless the offer is live, every
 * selected edge is offered or already held, and any addition fits the engine's room.
 * A strict removal never needs a free slot.
 */
export function replaceBlockGroup(
  offer: BlockOffer | null,
  blocker: ObjectId,
  members: readonly ObjectId[],
  selected: readonly ObjectId[],
): boolean {
  if (!isLiveBlockOffer(offer)) return false;
  const base = useUiStore.getState().blockerAssignments;
  const held = base.get(blocker);
  const group = new Set(members);
  const next = new Set(held);
  for (const id of group) next.delete(id);
  const limit = blockGroupLimit(offer.rooms, blocker, next.size, group.size);
  const offered = offeredTargets(offer, blocker);
  let adding = false;
  for (const id of selected) {
    if (!group.has(id) || next.has(id)) return false;
    if (!held?.has(id)) {
      if (!offered?.includes(id)) return false;
      adding = true;
    }
    next.add(id);
  }
  if (adding && selected.length > limit) return false;
  const assignments = new Map(base);
  if (next.size) assignments.set(blocker, next);
  else assignments.delete(blocker);
  useUiStore.setState({ blockerAssignments: assignments });
  return true;
}

/**
 * One click on a blocker or an attacker while the declare-blockers prompt is
 * up: pick (or unpick) a blocker that still has room, else toggle the edge for
 * the pending blocker. Applied only against a live offer.
 */
export function applyBlockClick(offer: BlockOffer | null, objectId: ObjectId): void {
  if (!isLiveBlockOffer(offer)) return;
  const ui = useUiStore.getState();
  if (canPickBlocker(offer, ui.blockerAssignments, objectId)) {
    ui.setPendingBlocker(ui.pendingBlocker === objectId ? null : objectId);
    return;
  }
  if (ui.pendingBlocker !== null) toggleBlock(offer, ui.pendingBlocker, objectId);
}

const MAX_QUEUED_CLICKS = 16;
let queuedClicks: { key: string; objectId: ObjectId }[] = [];

/**
 * A click that lands before the worker has answered for the live prompt is not
 * lost: it is held for that exact prompt and applied, in order, the moment the
 * offer binds. Clicks for a prompt that has since changed are dropped.
 */
export function queueBlockClick(objectId: ObjectId): void {
  const key = liveKey();
  const ui = useUiStore.getState();
  // Only while the answer is genuinely outstanding: not once it is bound (an
  // undo or another seat's turn suppresses edits on purpose).
  if (key === null || ui.blockOffer?.key === key || ui.combatMode !== "blockers") return;
  if (useGameStore.getState().pendingUndoId !== null || !getCanActForWaitingState()) return;
  queuedClicks = queuedClicks.filter((click) => click.key === key).slice(-(MAX_QUEUED_CLICKS - 1));
  queuedClicks.push({ key, objectId });
}

/** Drop every held click (the prompt they were made for is over; also between tests). */
export function resetBlockClickQueue(): void {
  queuedClicks = [];
}

function drainQueuedBlockClicks(offer: BlockOffer): void {
  const due = queuedClicks.filter((click) => click.key === offer.key);
  queuedClicks = [];
  for (const click of due) applyBlockClick(offer, click.objectId);
}

/** Toggle one blocker -> attacker edge through {@link replaceBlockGroup}. */
export function toggleBlock(offer: BlockOffer | null, blocker: ObjectId, attacker: ObjectId): boolean {
  const held = useUiStore.getState().blockerAssignments.get(blocker)?.has(attacker) === true;
  return replaceBlockGroup(offer, blocker, [attacker], held ? [] : [attacker]);
}

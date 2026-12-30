import { useLayoutEffect, useMemo } from "react";

import type { AttackTarget, ObjectId, WaitingFor } from "../adapter/types";
import type { ViewerInteraction } from "../adapter/generated/interaction";
import { getCanActForWaitingState, useCanActForWaitingState } from "../hooks/usePlayerId";
import { useGameStore } from "../stores/gameStore";
import { useUiStore, type AttackTargetDraft, type BlockerAssignments } from "../stores/uiStore";
import { blockGroupLimit, type BlockRooms } from "../utils/combat";

/**
 * The blocker draft: the player's staged blocker -> attacker edges, held against
 * the engine's offered room for the live `DeclareBlockers` prompt.
 *
 * The engine owns the arithmetic (`combat.rs::block_draft_rooms`) and publishes
 * the rooms in the prompt itself (`block_draft_rooms`), so the offer exists the
 * moment the prompt does, from whichever adapter delivered it: there is no second
 * engine to ask. This module only refuses any edit the rooms do not grant. A
 * missing row means no additions, never an unlimited grant. The engine still
 * validates the final declaration.
 */

export type BlockPrompt = Extract<WaitingFor, { type: "DeclareBlockers" }>;
export type AttackPrompt = Extract<WaitingFor, { type: "DeclareAttackers" }>;
export type { BlockRooms };

export interface BlockOffer {
  /** Identity of what the rooms answer: session, prompt contents and who may act. */
  key: string;
  prompt: BlockPrompt;
  rooms: BlockRooms;
}

export interface BlockDraft {
  /** The bound offer, or null before the live prompt is bound (one commit), after
   *  the prompt, undo state or acting seat moved on, or when this seat cannot
   *  act. No edit is possible without one. */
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
 * Key a block offer, or a kept attack draft, by the decision it belongs to, not by object identity: every state
 * commit replaces `waitingFor` and `viewerInteraction` with equal copies, and the
 * player's half-staged blocks must survive those. A new session, a changed prompt
 * (offered targets, capacities, rooms, constraints), a different acting seat, a new
 * engine interaction id or an approved rewind is a new key, so staged blocks never
 * carry from one decision into another.
 *
 * The interaction id is the engine's own identity for the decision (the viewer's
 * `interactionIds`, published outside the bounded opportunity list and bound in the same
 * snapshot as the prompt; the server rotates its interaction session on an approved
 * takeback). It is what makes a restored prompt that is byte-equal to the discarded one a
 * different decision the instant the restored state arrives, before the separate takeback
 * notice that bumps `rewindCount`, even when a large board's projection dropped its
 * opportunities. The rewind count joins the key only when the engine published no id (a
 * viewer with no projection): then the count is the only identity there is. With an id,
 * the late notice must not change the key, or it would wipe what the player staged on the
 * restored decision in the meantime. An unchanged id (an equal re-issue of the same
 * decision: a preference, a hand reorder by either seat, arming Pass turn) keeps the key; a
 * 3+-seat concede, which the engine classifies as a new decision, rotates it.
 */
export function declarationKey(
  prompt: BlockPrompt | AttackPrompt,
  generation: number,
  viewer: ViewerInteraction | null,
  rewind: number,
): string {
  let body = promptJson.get(prompt);
  if (body === undefined) {
    body = stableJson(prompt.data);
    promptJson.set(prompt, body);
  }
  const submitters = viewer ? `${viewer.canSubmit}:${viewer.authorizedSubmitters?.join(",") ?? ""}` : "-";
  const interactions = viewer?.interactionIds?.join(",") ?? "";
  const identity = interactions === "" ? `r${rewind}` : `i${interactions}`;
  return `${generation}|${identity}|${submitters}|${body}`;
}

function liveKey(): string | null {
  const game = useGameStore.getState();
  return game.waitingFor?.type === "DeclareBlockers"
    ? declarationKey(game.waitingFor, game.gameSessionGeneration, game.viewerInteraction, game.rewindCount)
    : null;
}

/** The live attack declaration's key, or null while none is up. */
export function liveAttackKey(): string | null {
  const game = useGameStore.getState();
  return game.waitingFor?.type === "DeclareAttackers"
    ? declarationKey(game.waitingFor, game.gameSessionGeneration, game.viewerInteraction, game.rewindCount)
    : null;
}

/**
 * The tab and targets left behind when the attack window last closed, for the attackers selected now.
 * Null for another decision. The key holds the offered targets too, so one the engine no longer
 * offers never comes back.
 */
export function readAttackTargetDraft(
  attackers: readonly ObjectId[],
): { mode: AttackTargetDraft["mode"]; assignments: Map<ObjectId, AttackTarget | null> } | null {
  const draft = useUiStore.getState().attackTargetDraft;
  if (draft === null || draft.key !== liveAttackKey()) return null;
  const assignments = new Map(attackers.map((id): [ObjectId, AttackTarget | null] =>
    [id, draft.assignments.get(id) ?? null]));
  return { mode: draft.mode, assignments };
}

export function useBlockDraft(): BlockDraft {
  const prompt = useGameStore((s) => s.waitingFor);
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const viewer = useGameStore((s) => s.viewerInteraction);
  const undo = useGameStore((s) => s.pendingUndoId);
  const rewind = useGameStore((s) => s.rewindCount);
  const canAct = useCanActForWaitingState();
  const binding = useUiStore((s) => s.blockOffer);
  const key = useMemo(
    () => (prompt?.type === "DeclareBlockers" ? declarationKey(prompt, generation, viewer, rewind) : null),
    [prompt, generation, viewer, rewind],
  );
  const offer = binding !== null && binding.key === key && undo === null && canAct ? binding : null;
  const assignments = useUiStore((s) => (offer ? s.blockerAssignments : EMPTY));
  return { offer, assignments, canAct };
}

/**
 * Bind the live prompt's own rooms as the offer, once per decision. The rooms are
 * read from the prompt, so nothing is awaited and nothing can be withheld.
 *
 * The effect depends on the offer key, not on object identity, so the equal
 * copies every commit installs neither rebind nor wipe the staged blocks. A new
 * key (another prompt, session, acting seat or rewind) starts empty, and the
 * staging is dropped once the prompt is gone. It runs in the layout phase, so the
 * offer is bound in the same commit as the prompt: no click can land before it.
 *
 * A different decision drops the previous one's offer and staging even while this
 * seat cannot act (another seat's prompt is up); only the same decision seen while
 * this seat momentarily cannot act keeps its staging and just hides the offer (see
 * {@link useBlockDraft}). Nothing therefore survives an excursion to another
 * seat's prompt, whatever order a takeback's state and notice arrive in.
 */
export function useBindBlockOffer(enabled: boolean) {
  const prompt = useGameStore((s) => s.waitingFor);
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const viewer = useGameStore((s) => s.viewerInteraction);
  const rewind = useGameStore((s) => s.rewindCount);
  const key = prompt?.type === "DeclareBlockers" ? declarationKey(prompt, generation, viewer, rewind) : null;
  useLayoutEffect(() => {
    const bound = useUiStore.getState().blockOffer;
    if (key === null || (bound !== null && bound.key !== key)) {
      if (bound) useUiStore.setState({ blockOffer: null, blockerAssignments: new Map(), pendingBlocker: null });
      if (key === null) return;
    }
    const live = useGameStore.getState().waitingFor;
    if (!enabled || live?.type !== "DeclareBlockers" || liveKey() !== key) return;
    if (useUiStore.getState().blockOffer?.key === key) return;
    const offer: BlockOffer = { key, prompt: live, rooms: live.data.block_draft_rooms ?? {} };
    useUiStore.setState({ blockOffer: offer, blockerAssignments: new Map(), pendingBlocker: null });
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
  return editBlockGroup(offer, blocker, members, selected) !== false;
}

function editBlockGroup(offer: BlockOffer | null, blocker: ObjectId, members: readonly ObjectId[], selected: readonly ObjectId[]) {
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
  return assignments;
}

// A single held block can move when there's no room left. With several held
// edges, never guess which one the player meant to give up.
function movableTargets(offer: BlockOffer, blocker: ObjectId, count: number) {
  return count === 1 || blockGroupLimit(offer.rooms, blocker, count, 1) > 0
    ? offeredTargets(offer, blocker) : undefined;
}

export function blockAimTargets(offer: BlockOffer, assignments: BlockerAssignments, blocker: ObjectId) {
  const held = assignments.get(blocker);
  const targets = movableTargets(offer, blocker, held?.size ?? 0);
  return (held ? targets?.filter((id) => !held.has(id)) : targets) ?? [];
}

function canAimBlock(offer: BlockOffer, blocker: ObjectId, attacker: ObjectId, held: ReadonlySet<ObjectId> | undefined) {
  return !held?.has(attacker) && movableTargets(offer, blocker, held?.size ?? 0)?.includes(attacker);
}

export function aimBlock(offer: BlockOffer, blocker: ObjectId, attacker: ObjectId) {
  const assignments = useUiStore.getState().blockerAssignments;
  const held = assignments.get(blocker);
  if (!canAimBlock(offer, blocker, attacker, held)) return false;
  const selected = [attacker];
  const members = held && !canToggleBlock(offer, assignments, blocker, attacker) ? [...held, attacker] : selected;
  return editBlockGroup(offer, blocker, members, selected);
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

/** Toggle one blocker -> attacker edge through {@link replaceBlockGroup}. */
export function toggleBlock(offer: BlockOffer | null, blocker: ObjectId, attacker: ObjectId): boolean {
  const held = useUiStore.getState().blockerAssignments.get(blocker)?.has(attacker) === true;
  return replaceBlockGroup(offer, blocker, [attacker], held ? [] : [attacker]);
}

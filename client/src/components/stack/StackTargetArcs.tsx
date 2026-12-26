import { useContext, useEffect, useMemo, useState } from "react";

import type { GameObject, GameState, ObjectId, StackEntry, StackEntryDisplay, TargetRef } from "../../adapter/types.ts";
import { attachedHosts } from "../../animation/cardAttach.ts";
import { drawnPendingCastHold } from "../../animation/stackAnchor.ts";
import { ArrowPlane } from "../../arrows/ArrowPlane.tsx";
import { targetRelations, type ArrowRelation } from "../../arrows/arrowRelations.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { ARROW_FOCUS_REST_MS } from "../../hooks/useArrowFocusTarget.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { StackPanelLeavingContext } from "./stackPanelLeaving.ts";

interface StackTargetArcsProps {
  stack: StackEntry[];
  activeEntryId: ObjectId | null;
  isCollapsed: boolean;
  detailsByEntry: Record<string, StackEntryDisplay>;
  stackEntryRepresentatives: ReadonlyMap<ObjectId, ObjectId>;
}

const NONE: readonly ArrowRelation[] = [];
const NONE_DEPARTED: ReadonlySet<string> = new Set();

/** Whether the state the animation is heading to has this card gone: the spell is still there
 *  and no longer calls the target current, or the card is leaving its zone. The spell's own leaving says
 *  nothing: a target that survives it keeps its arrow until the row goes. */
function departs(coming: GameState, source: ObjectId, slot: number, target: Extract<TargetRef, { Object: ObjectId }>, shown: GameObject | undefined): boolean {
  const still = coming.derived?.stack_entry_details?.[String(source)];
  if (still !== undefined && (still.targets?.[slot] === undefined || still.targets[slot].current === false)) return true;
  const next = coming.objects[target.Object];
  return next === undefined || next.zone !== shown?.zone || next.incarnation !== shown?.incarnation;
}

/** The entry whose arrows are bright. While the stack stays the same, another entry must
 *  have been the active one for a moment first: a mouse on its way across the stack to a
 *  button would otherwise fade every arrow out and back in. */
function useRestedEntry(activeEntryId: ObjectId | null, stackIds: string): ObjectId | null {
  const [rested, setRested] = useState({ activeEntryId, stackIds });
  const sameStack = rested.stackIds === stackIds;
  if (!sameStack) setRested({ activeEntryId, stackIds });
  const waits = sameStack && rested.activeEntryId !== activeEntryId;
  useEffect(() => {
    if (!waits) return undefined;
    const timer = window.setTimeout(() => setRested({ activeEntryId, stackIds }), ARROW_FOCUS_REST_MS);
    return () => window.clearTimeout(timer);
  }, [activeEntryId, stackIds, waits]);
  return sameStack ? rested.activeEntryId : activeEntryId;
}

/** The arrows from what is on the stack to its targets. They go as soon as the panel
 *  starts to leave: what they told has happened. */
export function StackTargetArcs({
  stack,
  activeEntryId,
  isCollapsed,
  detailsByEntry,
  stackEntryRepresentatives,
}: StackTargetArcsProps) {
  const game = useGameStore((s) => s.gameState);
  const objects = game?.objects;
  // Read-forward deliveries publish the events without a paired presentation receipt.
  const events = useGameStore((s) => s.eventsPresented && s.pendingUndoId === null ? s.events : null);
  const hosts = useMemo(() => game && events?.length ? attachedHosts(events, game) : null, [events, game]);
  const flightVeiledObjectIds = useAnimationStore((s) => s.flightVeiledObjectIds);
  const flightVeilScopes = useAnimationStore((s) => s.flightVeilScopes);
  const coming = useAnimationStore((s) => s.animationNewState);
  const board = useGameStore((s) => `${s.gameSessionGeneration}:${s.rewindCount}:${s.lastCommittedSeq}`);
  // An arrow whose target has departed stays gone though the card is shown again or the coming
  // state is dropped, until the next board arrives. That board says itself what is still a
  // target: a cancelled cast can give one back.
  const [latch, setLatch] = useState({ board, keys: NONE_DEPARTED });
  const latched = latch.board === board ? latch.keys : NONE_DEPARTED;
  // A hold reveals itself when its cast flight lands without changing the veil
  // it already holds in common with the flight, so re-read the hold on the
  // hold's own reveal tick rather than waiting for an unrelated render.
  useAnimationStore((s) => s.pendingCastHoldShownAt);
  const panelLeaving = useContext(StackPanelLeavingContext);
  const brightEntryId = useRestedEntry(activeEntryId, stack.map(({ id }) => id).join(" "));

  // A held copy for a pending cast is the card drawn in place of its veiled
  // stack entry; the arrow starts on the copy that is shown.
  const heldIds = stack.filter(({ id }) => drawnPendingCastHold(id) !== null).map(({ id }) => id).join(" ");

  const { relations, departed } = useMemo(() => {
    const held = new Set(heldIds === "" ? [] : heldIds.split(" ").map(Number));
    const veil = { flightVeiledObjectIds, flightVeilScopes };
    // A card still flying to the stack has no arrow yet.
    const shown = stack.filter(({ id }) => held.has(id) || !flightVeilCovers(veil, id, "Stack"));
    const departed: string[] = [];
    const relations = targetRelations(shown, { details: detailsByEntry, objects, activeEntryId: brightEntryId, held, representatives: stackEntryRepresentatives })
      .filter(({ source, slot }) => {
        const target = detailsByEntry[String(source)]?.targets?.[slot]?.target;
        // A player's arrow stays until the spell's row goes: nothing on screen marks the
        // moment a player is out of the game.
        if (target === undefined || !("Object" in target)) return true;
        const object = objects?.[target.Object];
        const key = `${source}|${slot}|${target.Object}.${object?.incarnation ?? 0}`;
        if (latched.has(key)) return false;
        // A card is only judged while the animation has it off the board.
        const moving = target.Object !== source && flightVeiledObjectIds.has(target.Object);
        if (coming === null || !moving || !departs(coming, source, slot, target, object)) return true;
        departed.push(key);
        return false;
      });
    return { relations, departed };
  }, [
    brightEntryId, coming, detailsByEntry, flightVeilScopes, flightVeiledObjectIds, heldIds, latched, objects,
    stack, stackEntryRepresentatives,
  ]);

  const stacked = new Set(stack.map(({ id }) => String(id)));
  const kept = [...latched].filter((key) => stacked.has(key.split("|")[0]));
  if (departed.length > 0 || kept.length !== latch.keys.size || latch.board !== board) {
    setLatch({ board, keys: new Set([...kept, ...departed]) });
  }

  // A resolving attachment's arrow goes when its card lifts off, even if its row
  // is still painted during exit. Other arrows from that permanent can still be live.
  const liftedOff = ({ source, stackTarget }: ArrowRelation): boolean =>
    !!stackTarget && hosts?.get(stackTarget.sourceObjectId) === stackTarget.targetObjectId
    && !game?.stack.some(({ id }) => id === source);
  const visible = panelLeaving || isCollapsed ? NONE : hosts?.size ? relations.filter((arrow) => !liftedOff(arrow)) : relations;
  return <ArrowPlane level={GAME_Z_LAYER.spellArrow} cover="[data-stack-panel]" relations={visible}
    fadeAfterSourceHides={liftedOff} focus={null} striking={false} run={null} damageDone={false} />;
}

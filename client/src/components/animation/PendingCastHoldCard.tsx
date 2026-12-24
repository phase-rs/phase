import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { GAME_Z } from "../../constants/ui.ts";
import { holdFlightVeil } from "../../animation/presenters/flightVeilHold.ts";
import { usePendingCastSlotRect } from "../../hooks/usePendingCastSlotRect.ts";
import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { objectBack } from "../../services/sleeves.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { pendingCastObjectId } from "../../viewmodel/pendingCast.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { CastingBadge } from "../stack/CastingBadge.tsx";
import {
  stackNameTagHitTopPx, stackNameTagLeftPx, stackNameTagMaxWidthStyle, stackNameTagPillOffsetPx,
} from "../stack/stackLayout.ts";
import { ControllerNamePill } from "../stack/ControllerNamePill.tsx";
import { ResolvedAnimationImage, visibleAnimationImageSnapshot } from "./ResolvedAnimationImage.tsx";
const fill = { width: "100%", height: "100%", objectFit: "cover" } as const;

function subscribeVisibility(notify: () => void): () => void {
  document.addEventListener("visibilitychange", notify);
  return () => document.removeEventListener("visibilitychange", notify);
}
const readHidden = () => document.hidden;
/** One visual copy during the engine's outstanding cast, with no input surface. */
export function PendingCastHoldCard({ motionEnabled, flyingIds }: {
  motionEnabled: boolean;
  flyingIds: ReadonlySet<number>;
}) {
  const hidden = useSyncExternalStore(subscribeVisibility, readHidden, () => true);
  const game = useGameStore((s) => s.pendingUndoId == null ? s.gameState : null);
  const id = hidden || !motionEnabled ? null : pendingCastObjectId(game);
  const object = id === null ? null : game?.objects[id];
  // The caster is the same engine-provided live controller the stack entry
  // shows: the entry's derived display controller, else the entry's own.
  const pendingEntry = id === null ? undefined : game?.stack.find((entry) => entry.id === id);
  const pendingDetails = id === null ? undefined : game?.derived?.stack_entry_details?.[String(id)];
  const caster = pendingDetails?.controller ?? pendingEntry?.controller;
  const playerId = usePlayerId();
  const spectator = useSpectatorMode();
  const seatColor = useSeatColor(caster);
  // Subscribe for lobby-name updates; store helper owns display-name fallback.
  useMultiplayerStore((s) => s.playerNames);
  const casterName = caster === undefined ? "" : getPlayerDisplayName(caster, spectator ? undefined : playerId);
  // Wake only for the prompt's identity (waitingFor + pending_cast), not every
  // ordinary game-state commit, which would restart the bounded poll mid-flight.
  const promptRevision = useGameStore((s) => {
    const stateGame = s.pendingUndoId == null ? s.gameState : null;
    if (stateGame === null) return "none";
    const waiting = s.waitingFor ?? stateGame.waiting_for ?? null;
    const pending = stateGame.pending_cast;
    return [
      waiting?.type ?? "",
      pending?.object_id ?? "",
      pending?.activation_ability_index ?? "",
      pendingCastObjectId(stateGame) ?? "",
    ].join("|");
  });
  const slot = usePendingCastSlotRect(id, promptRevision);
  const visibleId = object?.id;
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const incarnation = object?.incarnation ?? 0;
  // While the held copy is drawn, the flight veil hides every surface of the
  // card: its stack entry, hand/fan/board copies. When the stack UI cannot fit
  // the copy, only the stack entry (and tab) stays as main draws it, including
  // its Casting badge; every other surface remains hidden. Take the new hold
  // before releasing the old so a mode switch never uncovers the card.
  const veilExceptStack = slot === null || slot.mode === "none";
  const veilRelease = useRef<(() => void) | null>(null);
  useLayoutEffect(() => {
    if (visibleId === undefined) {
      veilRelease.current?.();
      veilRelease.current = null;
      return;
    }
    const release = holdFlightVeil(visibleId, veilExceptStack ? "except-Stack" : "all");
    const previous = veilRelease.current;
    veilRelease.current = release;
    previous?.();
  }, [veilExceptStack, visibleId, generation, incarnation]);
  useLayoutEffect(() => () => {
    veilRelease.current?.();
    veilRelease.current = null;
  }, []);
  const holdShown = object !== undefined && id !== null && visibleId !== undefined
    && slot !== null && slot.mode !== "none" && !flyingIds.has(id);
  useLayoutEffect(() => {
    if (holdShown) useAnimationStore.getState().notePendingCastHoldShown();
  }, [holdShown]);

  if (!object || id === null) return null;
  if (slot === null || slot.mode === "none") {
    return createPortal(
      <div data-pending-cast-hold-mode="none" aria-hidden="true" style={{ display: "none" }} />,
      document.body,
    );
  }
  // A face-down cast (morph/disguise) is shown from its back even when the engine
  // reveals the underlying card to its controller.
  const face = object.face_down === true ? null : visibleAnimationImageSnapshot(object);
  const back = <CardBackFallback sleeve={objectBack(game, id)} style={fill} />;
  const rect = slot.rect;
  const inSlot = slot.mode === "in-slot";
  const cardSize = { width: rect.width, height: rect.height };
  // A pending cast is a spell: it has no ability bolt, so the name row keeps
  // main's spell placement (the entry's own top-most spell row).
  const nameTagLeft = stackNameTagLeftPx(cardSize, true, "left", false, false);
  return createPortal(
    <div data-pending-cast-hold={id} data-pending-cast-hold-mode={slot.mode} aria-hidden="true" style={{
      position: "fixed", left: rect.left, top: rect.top, width: rect.width, height: rect.height,
      // Below prompts: the copy waits while the player answers them.
      pointerEvents: "none", zIndex: GAME_Z.handReturn, borderRadius: 8,
      visibility: flyingIds.has(id) ? "hidden" : undefined,
    }}>
      <div style={{ width: "100%", height: "100%", borderRadius: 8, overflow: "hidden" }}>
        {face ? <ResolvedAnimationImage snapshot={face} size="normal" alt="" fallback={back} style={fill} /> : back}
      </div>
      {/* In the stack slot the held copy wears main's "Casting…" tag, fitted
          inside the panel's visible box by stackAnchor. The fallback wears none. */}
      {inSlot && <CastingBadge cardSize={cardSize} />}
      {/* The held copy wears main's controller pill at the same card-relative
          spot as the stack entry's name tag. Not a button: the copy takes no
          pointer input. */}
      {inSlot && caster !== undefined && (
        <div
          data-testid="pending-cast-hold-caster"
          className="pointer-events-none absolute z-20 flex items-start bg-transparent p-0"
          style={{
            left: nameTagLeft,
            top: stackNameTagHitTopPx(cardSize.height),
            maxWidth: stackNameTagMaxWidthStyle(cardSize.height),
            paddingTop: stackNameTagPillOffsetPx(cardSize.height),
          }}
        >
          <ControllerNamePill cardSize={cardSize} seatColor={seatColor} name={casterName} />
        </div>
      )}
    </div>,
    document.body,
  );
}

import { type CSSProperties, useMemo } from "react";
import { AbilityChoiceRing, useAbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { useTranslation } from "react-i18next";

import type { ObjectId } from "../../adapter/types.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { isUnbounded, pillsOf, useCounterDisplay } from "../../hooks/useCounterDisplay.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { cardImageLookup } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import {
  collectObjectActions,
  deriveActivationAffordances,
  resolveObjectActivation,
} from "../../viewmodel/cardActionChoice.ts";
import { COUNTER_COLORS, formatCounterType } from "../../viewmodel/cardProps.ts";
import { getWaitingForObjectChoiceIds } from "../../viewmodel/gameStateView.ts";
import { CardImage } from "../card/CardImage.tsx";
import { CounterTooltip } from "../ui/CounterTooltip.tsx";

interface Props {
  objectId: ObjectId;
  /** Pixel width to render. Height derives from the standard 1.4 card aspect
   *  ratio. Caller controls so the dialog can pick a size that suits its
   *  available width budget without DialogAttachmentCard guessing. */
  widthPx: number;
  /** Display-only cards keep their cues but omit click, focus and key handlers. */
  readOnly?: boolean;
  /** Close the enclosing AttachmentsDialog. Called after any interaction that
   *  advances engine state to a prompt the player resolves on the BOARD rather
   *  than in this dialog — target-select (the enchant/equip target is a
   *  battlefield object, not a dialog card) and activation (e.g. Equip
   *  transitions to `EquipTarget`, which needs the board visible). The
   *  multi-ability picker is the one exception: it floats above independently,
   *  so the dialog closes only after the picker itself dispatches.
   *
   *  Optional: the inert, read-only `AurasHoverPreview` renders these cards
   *  purely for display, so no interaction —
   *  hence no dismiss — is ever possible there and it omits the callback. */
  onDismiss?: () => void;
}

/**
 * Full Scryfall card image rendered for the AttachmentsDialog (large enough
 * to read oracle text, mana cost, type line, P/T) with the two interaction
 * carve-outs that matter for player-attached Auras: click-to-target when the
 * engine is asking for an enchantment target, and click-to-activate when the
 * Aura has activated abilities. Counter badges overlay the top-right corner
 * for Auras that accumulate counters (rare but exists).
 *
 * Deliberately NOT using `<PermanentCard>`:
 *   - PermanentCard hardcodes `size="small"` for the image (battlefield-
 *     compact); the dialog needs Scryfall `"normal"` for readability.
 *   - PermanentCard layers a lot of battlefield-specific chrome (attachment
 *     peek-out, exile ghosts, glow rings for combat / mana-cost / undo-tap,
 *     P/T box, layoutId animation, tap rotation) — none of it is meaningful
 *     for an Aura sitting in a viewer modal.
 *   - PermanentCard reads `useBoardInteractionState`, a React context only
 *     populated under `<GameBoard>`. The dialog mounts under `<DialogHost>`
 *     where that context returns empty sets, so target/activatable signals
 *     would be blank anyway. Reading directly from gameStore.waitingFor /
 *     legalActionsByObject is the right source here.
 */
export function DialogAttachmentCard({ objectId, widthPx, readOnly = false, onDismiss }: Props) {
  const { t } = useTranslation("game");
  const canActForWaitingState = useCanActForWaitingState();
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);

  // Target eligibility: pulled directly from the engine's WaitingFor state via
  // the same authority the battlefield uses (`GameBoard` seeds
  // `validTargetObjectIds` from `getWaitingForObjectChoiceIds`, and
  // `PermanentCard` dispatches `ChooseTarget` on a click). A player-attached
  // Aura (Curse cycle) has no host permanent, so it renders only here — reading
  // a narrower prompt set than the board made it unreachable for every
  // object-choice prompt other than plain targeting. CR 707.9: Copy Enchantment
  // asks for an enchantment to copy via `CopyTargetChoice`, and an attached
  // Curse is an enchantment permanent (CR 303.4a), so it must be clickable.
  const isValidTarget = useGameStore((s) => {
    const wf = s.waitingFor;
    if (!canActForWaitingState) return false;
    return getWaitingForObjectChoiceIds(wf).includes(objectId);
  });

  // Activation: collect every legal action the engine has registered against
  // this Aura. Auras with activated abilities are rare (most are static or
  // triggered) but the engine surfaces them through the same per-object
  // legal-action map that PermanentCard consumes on the battlefield.
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const objectActions = useMemo(
    () => (legalActionsByObject ? collectObjectActions(legalActionsByObject, objectId) : []),
    [legalActionsByObject, objectId],
  );
  // THE single authority — the same affordance sets the battlefield ring reads,
  // so this dialog can never offer an activation the board would refuse. It
  // replaces an `objectActions.length > 0` test that had no WaitingFor gate and
  // no seat gate.
  const affordances = useMemo(
    () =>
      deriveActivationAffordances(waitingFor, canActForWaitingState, legalActionsByObject, objects),
    [waitingFor, canActForWaitingState, legalActionsByObject, objects],
  );
  const isActivatable =
    affordances.activatableObjectIds.has(objectId)
    || affordances.manaTappableObjectIds.has(objectId);

  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);

  const { handlers, firedRef } = useCardHover(objectId);

  // CR 122.1 + CR 306.5c: the engine's counter-display projection is the single authority —
  // it already dropped zero FINITE rows, split the loyalty total out of the pill strip, and
  // ordered the pills, so nothing is filtered or sorted here. Called ABOVE the `!obj` early
  // return: a hook below it would be conditional and break render order (`tsc` cannot see it).
  const counters = pillsOf(useCounterDisplay(objectId));
  const choosing = useAbilityChoiceRing(objectId);

  if (!obj) return null;

  const lookup = cardImageLookup(obj);

  const sizeVars: CSSProperties = {
    "--card-w": `${widthPx}px`,
    "--card-h": `${Math.round(widthPx * 1.4)}px`,
  } as CSSProperties;

  const onClick = () => {
    if (firedRef.current) {
      firedRef.current = false;
      return;
    }
    if (isValidTarget) {
      dispatchAction({ type: "ChooseTarget", data: { target: { Object: objectId } } });
      // Auto-close on target select: the user's intent was decisive ("I
      // picked this target"). The engine moves to the next prompt; leaving
      // the dialog mounted would obscure that next prompt for no reason.
      onDismiss?.();
      return;
    }
    if (isActivatable) {
      // #506: the lone-action auto-dispatch decision belongs to the shared
      // authority, never re-implemented here. `onDismiss` fires on both outcomes
      // exactly as before — the board must be reachable for whatever the
      // activation asks next (Equip → `EquipTarget`), and the multi-ability
      // picker floats independently above this dialog.
      const verdict = resolveObjectActivation(objectActions, obj, affordances, objectId);
      switch (verdict.kind) {
        case "dispatch":
          dispatchAction(verdict.action);
          onDismiss?.();
          return;
        case "choose":
          setPendingAbilityChoice({ objectId, actions: verdict.actions });
          onDismiss?.();
          return;
        case "none":
          // Reachable only through the render→click staleness window: the cyan
          // ring was painted from a bucket this click no longer sees. Doing
          // nothing — and NOT dismissing — is correct, and is what the old
          // if/else chain did.
          return;
        default: {
          // CLAUDE.md "exhaustive match without wildcard fallbacks": a new
          // ObjectActivation variant is a compile error here, never a silent drop.
          const _exhaustive: never = verdict;
          return _exhaustive;
        }
      }
    }
  };

  // Glow ring conveys actionability — same color vocabulary PermanentCard
  // uses (lime for valid target, cyan for activatable) so the dialog reads
  // visually consistent with the battlefield.
  // The open chooser's ring (drawn below) replaces this glow: it is the same cyan.
  const glowClass = choosing
    ? ""
    : isValidTarget
      ? "outline outline-2 outline-black/80 ring-4 ring-lime-300 shadow-[0_0_18px_6px_rgba(190,242,100,0.72),inset_0_0_18px_4px_rgba(190,242,100,0.22)]"
      : isActivatable
        ? "ring-2 ring-cyan-400 shadow-[0_0_14px_4px_rgba(34,211,238,0.55)]"
        : "";

  // A read-only card keeps its cue but takes no click, focus or key.
  const interactive = !readOnly && (isValidTarget || isActivatable);

  return (
    <div
      {...handlers}
      // A click that ends a long press belongs to the preview it opened, so it
      // is swallowed in the capture phase before it reaches the card or a
      // counter inside it that opens on a tap, as useInspectHoverProps does.
      onClickCapture={(event) => {
        if (!firedRef.current) return;
        event.stopPropagation();
        firedRef.current = false;
      }}
      onClick={interactive ? onClick : undefined}
      role={interactive ? "button" : undefined}
      tabIndex={interactive ? 0 : undefined}
      onKeyDown={
        interactive
          ? (e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onClick();
              }
            }
          : undefined
      }
      style={sizeVars}
      className={`relative inline-block rounded-lg ${glowClass} ${interactive ? "cursor-pointer" : "cursor-default"}`}
    >
      <CardImage
        cardName={lookup.name}
        faceIndex={lookup.faceIndex}
        oracleId={lookup.oracleId}
        faceName={lookup.faceName}
        ownerPrinting={lookup.ownerPrinting}
        size="normal"
      />
      <AbilityChoiceRing objectId={objectId} />
      {isValidTarget && (
        <div className="pointer-events-none absolute left-1 top-1 z-30 rounded bg-lime-300 px-1.5 py-0.5 text-[9px] font-black uppercase leading-none tracking-normal text-black ring-1 ring-black/70 shadow-[0_1px_4px_rgba(0,0,0,0.75)]">
          {t("attachments.target")}
        </div>
      )}
      {counters.length > 0 && (
        <div className="absolute right-1 top-1 z-[60] flex flex-col gap-0.5">
          {counters.map((row) => {
            const type = row.counter;
            // CR 732.2a / CR 701.34a: an accepted counter-growth loop pumps this counter
            // unboundedly — render ∞ instead of the (still-finite) real count.
            const unbounded = isUnbounded(row);
            return (
              <CounterTooltip
                key={type}
                type={type}
                count={row.count}
                isUnbounded={unbounded}
                // An interactive card's tap targets or activates it; an inert
                // card's tap does nothing, so a tap opens the counter's
                // explanation instead.
                touch={interactive ? "ignore" : "toggle"}
              >
                <span
                  className={`rounded px-1 text-[10px] font-bold text-white ${COUNTER_COLORS[type] ?? "bg-purple-600"}`}
                >
                  {formatCounterType(type)} {unbounded ? "∞" : `x${row.count}`}
                </span>
              </CounterTooltip>
            );
          })}
        </div>
      )}
    </div>
  );
}

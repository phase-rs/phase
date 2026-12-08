import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { AttackTarget, ObjectId, WaitingFor } from "../../adapter/types.ts";
import { usePlayerId, useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { dispatchAction, dispatchResolveAll } from "../../game/dispatch.ts";
import { dispatchPassTurn } from "../../game/passTurnRequest.ts";
import { isPassWithheld } from "../../viewmodel/passAdmission.ts";
import { usePriorityAttentionClass } from "../../hooks/usePriorityAttention.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { blockerAssignmentPairs, useUiStore } from "../../stores/uiStore.ts";
import { buildAttacks, hasMultipleAttackTargets, getValidAttackTargets, getValidAttackTargetsByAttacker } from "../../utils/combat.ts";
import { gameButtonClass } from "../ui/buttonStyles.ts";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { AttackTargetPicker } from "../controls/AttackTargetPicker.tsx";
import { ManaCostSymbols } from "../mana/ManaCostSymbols.tsx";

type ActionButtonMode =
  | "combat-attackers"
  | "combat-blockers"
  | "priority-stack"
  | "priority-empty"
  | "hidden";

function getActionButtonMode(
  waitingFor: WaitingFor | null | undefined,
  stackLength: number,
  canAct: boolean,
): ActionButtonMode {
  if (!waitingFor || !canAct) return "hidden";

  if (waitingFor.type === "DeclareAttackers") {
    return "combat-attackers";
  }
  if (waitingFor.type === "DeclareBlockers") {
    return "combat-blockers";
  }
  if (waitingFor.type === "Priority") {
    return stackLength > 0 ? "priority-stack" : "priority-empty";
  }

  return "hidden";
}

// The corner's priority controls are solid and stacked: what a press arms or
// resolves in bulk sits above, the pass itself is the large button below. Their
// colours are local so the shared game-button tones stay as they are.
const CORNER_TONE = {
  resolve: "border-emerald-300/50 bg-emerald-600 text-white hover:bg-emerald-500",
  step: "border-blue-300/50 bg-blue-600 text-white hover:bg-blue-500",
  nextTurn: "border-amber-200/60 bg-amber-600 text-white hover:bg-amber-500",
  secondary: "border-white/20 bg-slate-700 text-slate-50 hover:bg-slate-600",
  stop: "border-orange-200/60 bg-orange-600 text-white hover:bg-orange-500",
} as const;

// Phones and short screens keep compact heights; the 56px pass button and its
// hint line start at tablet size.
const CORNER_SIZE = {
  primary:
    "flex-col [@media(min-height:501px)_and_(min-width:640px)]:!min-h-14 [@media(min-height:501px)_and_(min-width:640px)]:!text-sm [@media(max-height:500px)]:!min-w-[var(--corner-primary-min,5.5rem)] tight-rail:[@media(max-height:500px)]:flex-auto tight-rail:[@media(max-height:500px)]:!py-0",
  secondary:
    "flex-1 max-lg:portrait:flex-none max-sm:portrait:flex-1 touch-tablet:!min-h-11 [@media(max-height:500px)]:!min-w-[var(--corner-secondary-min,4.5rem)] tight-rail:[@media(max-height:500px)]:flex-none tight-rail:[@media(max-height:500px)]:whitespace-nowrap",
} as const;

function cornerButtonClass(
  tone: keyof typeof CORNER_TONE,
  size: keyof typeof CORNER_SIZE,
  disabled: boolean,
  className = "",
): string {
  return `group relative inline-flex min-h-9 min-w-0 cursor-pointer items-center justify-center rounded-[9px] border border-solid px-2 py-1 text-center text-[11px] font-semibold leading-tight transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60 lg:text-xs [@media(max-height:500px)]:!min-h-7 [@media(max-height:500px)]:!py-0.5 [@media(max-height:500px)]:!text-[10px] tight-rail:[@media(max-height:500px)]:!px-0.5 ${CORNER_TONE[tone]} ${CORNER_SIZE[size]}${disabled ? " pointer-events-none opacity-40" : ""}${className ? ` ${className}` : ""}`;
}

// A short screen has no height for two rows, so the pass sits beside the others.
// On a tight short rail, size the lesser controls to their labels and let the
// primary use the remaining width. Override the width variables, not competing
// important min-width rules; no other viewport or panel dimension changes.
const CORNER_STACK =
  "flex w-full flex-col gap-1.5 max-lg:portrait:gap-1 [@media(max-height:500px)]:w-auto [@media(max-height:500px)]:flex-row-reverse [@media(max-height:500px)]:gap-1 tight-rail:[@media(max-height:500px)]:w-full tight-rail:[@media(max-height:500px)]:[--corner-primary-min:min-content] tight-rail:[@media(max-height:500px)]:[--corner-secondary-min:0px]";
const CORNER_ROW =
  "flex gap-1.5 max-lg:portrait:flex-col max-lg:portrait:gap-1 max-sm:portrait:flex-row [@media(max-height:500px)]:gap-1 tight-rail:[@media(max-height:500px)]:!flex-[0_1_auto] tight-rail:[@media(max-height:500px)]:min-w-min";

export function ActionButton() {
  const { t } = useTranslation("game");
  const priorityTooltipId = useId();
  const resolveTooltipId = useId();
  const resolveAllTooltipId = useId();
  const passToEndTooltipId = useId();
  const playerId = usePlayerId();
  const stateDisplay = useStateDisplay();
  const canActForWaitingState = useCanActForWaitingState();
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const stackLength = useGameStore((s) => s.gameState?.stack.length ?? 0);
  // CR 723.5: the engine names the seats whose turn-boundary request this
  // viewer's CancelAutoPass would withdraw (null while no interaction is
  // published). The viewer's own `auto_pass` entry cannot say: a controlled seat
  // keeps an entry it cannot cancel, and a controller holds none for the seat
  // it controls.
  const cancelSeatCount = useGameStore((s) => s.viewerInteraction
    ? (s.viewerInteraction.passTurnCancelSeats?.length ?? 0)
    : null);
  // A Pass turn the engine holds for a response is a live priority window: the
  // real row stays, with Stop passing in it (PassPriority keeps the armed
  // request).
  const heldForResponse = useGameStore((s) => s.viewerInteraction?.passTurnResponseTo != null);
  const combatAttackers = useGameStore(
    (s) => s.gameState?.combat?.attackers,
  );
  const combatAttackerIds = useMemo(
    () => combatAttackers?.map((a) => a.object_id) ?? [],
    [combatAttackers],
  );

  const selectedAttackers = useUiStore((s) => s.selectedAttackers);
  const selectAllAttackers = useUiStore((s) => s.selectAllAttackers);
  const blockerAssignments = useUiStore((s) => s.blockerAssignments);
  const assignBlocker = useUiStore((s) => s.assignBlocker);
  const removeBlockerAssignment = useUiStore((s) => s.removeBlockerAssignment);
  const clearCombatSelection = useUiStore((s) => s.clearCombatSelection);
  const setCombatMode = useUiStore((s) => s.setCombatMode);
  const setCombatClickHandler = useUiStore((s) => s.setCombatClickHandler);
  const pendingBlocker = useUiStore((s) => s.pendingBlocker);
  const setPendingBlocker = useUiStore((s) => s.setPendingBlocker);

  const blockerPairs = useMemo(
    () => blockerAssignmentPairs(blockerAssignments),
    [blockerAssignments],
  );

  const canCompanionToHand = useGameStore((s) =>
    s.legalActions.some((a) => a.type === "CompanionToHand"),
  );

  // CR 116.2c: this ordered offer list is projected by the engine. Each action
  // already carries its engine-authored display name and cost, so the frontend
  // renders and dispatches it unchanged.
  const endContinuousEffectOffers = useGameStore(
    (s) => s.endContinuousEffectOffers,
  );

  // CR 117.4: the engine names where this pass leads; the client only formats
  // it. A step reads as its own name, the button's own text naming what the
  // pass does. Absent or `Unknown` reads as a plain pass. A pass the engine does
  // not offer disables the pass control. The secondary's `SetAutoPass` has its
  // own engine-published refusal.
  const destination = useGameStore((s) => s.gameState?.derived?.pass_destination);
  // CR 117.1 + CR 117.4: the engine publishes when the viewer's own Resolve
  // All run waits on their explicit pass at this window. It only decides that
  // Resolve is shown; `passWithheld` still decides whether it can be pressed.
  const stackRunPause = useGameStore((s) => s.gameState?.derived?.stack_run_pause);
  const passWithheld = useGameStore(isPassWithheld);
  const autoPassRefused = useGameStore((s) => s.gameState?.derived?.auto_pass_refusal != null);
  const passLabel =
    destination?.type === "Step"
      ? t(`phaseName.${destination.data}`)
      : destination?.type === "NextTurn"
        ? t("advance.toNextTurn")
        : t("advance.passPriority");

  const mode = getActionButtonMode(waitingFor, stackLength, canActForWaitingState);
  const attentionClass = usePriorityAttentionClass(canActForWaitingState);

  // Skip-confirm state for No Attacks / No Blocks
  const [skipArmed, setSkipArmed] = useState<"attackers" | "blockers" | null>(null);
  const skipTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Attack target picker visibility (multiplayer)
  const [showTargetPicker, setShowTargetPicker] = useState(false);
  const isMultiTarget = hasMultipleAttackTargets(gameState);
  const validAttackTargets = getValidAttackTargets(gameState);
  const validAttackTargetsByAttacker = getValidAttackTargetsByAttacker(gameState);

  // Reset skip-confirm when mode changes
  useEffect(() => {
    setSkipArmed(null);
    if (skipTimerRef.current) {
      clearTimeout(skipTimerRef.current);
      skipTimerRef.current = null;
    }
  }, [mode]);

  // Set combat mode and register click handlers
  useEffect(() => {
    if (mode === "combat-attackers") {
      setCombatMode("attackers");
    } else if (mode === "combat-blockers") {
      setCombatMode("blockers");
    }
    return () => {
      if (mode === "combat-attackers" || mode === "combat-blockers") {
        clearCombatSelection();
      }
    };
  }, [mode, setCombatMode, clearCombatSelection]);

  // Valid blocker IDs from engine
  const validBlockerIds = useMemo(
    () =>
      waitingFor?.type === "DeclareBlockers"
        ? (waitingFor.data.valid_blocker_ids ?? [])
        : [],
    [waitingFor],
  );

  // Per-blocker valid attacker targets from engine
  const validBlockTargets = useMemo(
    () =>
      waitingFor?.type === "DeclareBlockers"
        ? (waitingFor.data.valid_block_targets ?? {})
        : {},
    [waitingFor],
  );

  // A new declaration prompt invalidates a partially selected blocker from the
  // prior prompt, even though both prompts share the same combat mode.
  const blockerPrompt = waitingFor?.type === "DeclareBlockers" ? waitingFor : null;
  useEffect(() => {
    setPendingBlocker(null);
  }, [blockerPrompt, setPendingBlocker]);

  // Blocker click handler
  const handleBlockerClick = useCallback(
    (objectId: ObjectId) => {
      // Selecting a blocker never clears its other assignments: one blocker can
      // be assigned to multiple attackers. A second click on an attacker toggles
      // only that pair, using the engine-provided candidate list.
      if (validBlockerIds.includes(objectId) && validBlockTargets[objectId]?.length > 0) {
        setPendingBlocker(pendingBlocker === objectId ? null : objectId);
        return;
      }

      if (pendingBlocker !== null) {
        const validTargetsForBlocker = validBlockTargets[pendingBlocker] ?? [];
        if (combatAttackerIds.includes(objectId) && validTargetsForBlocker.includes(objectId)) {
          if (blockerAssignments.get(pendingBlocker)?.has(objectId)) {
            removeBlockerAssignment(pendingBlocker, objectId);
          } else {
            assignBlocker(pendingBlocker, objectId);
          }
        }
      }
    },
    [pendingBlocker, setPendingBlocker, validBlockerIds, validBlockTargets, combatAttackerIds, assignBlocker, blockerAssignments, removeBlockerAssignment],
  );

  useEffect(() => {
    if (mode === "combat-blockers") {
      setCombatClickHandler(handleBlockerClick);
    }
    return () => {
      if (mode === "combat-blockers") {
        setCombatClickHandler(null);
      }
    };
  }, [mode, handleBlockerClick, setCombatClickHandler]);

  // Reset pending blocker on mode change
  useEffect(() => {
    setPendingBlocker(null);
  }, [mode, setPendingBlocker]);

  // Valid attacker IDs from engine
  const validAttackerIds =
    waitingFor?.type === "DeclareAttackers"
      ? (waitingFor.data.valid_attacker_ids ?? [])
      : [];

  // -- Handlers --

  function handleSkipConfirm(skipType: "attackers" | "blockers") {
    if (skipArmed === skipType) {
      // Second tap: dispatch
      if (skipTimerRef.current) {
        clearTimeout(skipTimerRef.current);
        skipTimerRef.current = null;
      }
      setSkipArmed(null);
      if (skipType === "attackers") {
        dispatchAction({ type: "DeclareAttackers", data: { attacks: [] } });
      } else {
        dispatchAction({ type: "DeclareBlockers", data: { assignments: [] } });
      }
    } else {
      // First tap: arm
      setSkipArmed(skipType);
      skipTimerRef.current = setTimeout(() => {
        setSkipArmed(null);
        skipTimerRef.current = null;
      }, 1200);
    }
  }

  function handleConfirmAttackers() {
    if (isMultiTarget) {
      setShowTargetPicker(true);
      return;
    }
    const attacks = buildAttacks(
      selectedAttackers,
      validAttackTargetsByAttacker,
      validAttackTargets,
    );
    if (attacks == null) {
      // A present support map can authoritatively give a selected candidate no
      // selectable targets. Keep the complete selection in the picker rather
      // than silently sending a shortened declaration; only the engine decides
      // whether an eventual full declaration is accepted.
      setShowTargetPicker(true);
      return;
    }
    dispatchAction({
      type: "DeclareAttackers",
      data: { attacks },
    });
  }

  function handleTargetPickerConfirm(attacks: [ObjectId, AttackTarget][]) {
    setShowTargetPicker(false);
    dispatchAction({ type: "DeclareAttackers", data: { attacks } });
  }

  function handleConfirmBlockers() {
    dispatchAction({
      type: "DeclareBlockers",
      data: { assignments: blockerPairs },
    });
  }

  function handleClearAttackers() {
    clearCombatSelection();
    setCombatMode("attackers");
  }

  function handleClearBlockers() {
    clearCombatSelection();
    setCombatMode("blockers");
  }

  // The one displayed decision model classifies the armed auto-pass. A
  // committed human authorization is visible and revocable; the AI's internal
  // recheck session is a decision policy, not a human-owned UI state, and
  // reads as no auto-pass.
  // A Pass turn the engine holds for a response is classified as an ordinary
  // priority window by the shared projection (`passTurnResponseTo`), so it
  // arrives here as no auto-pass and draws the real priority row, whose Stop
  // passing cancels it (PassPriority keeps the armed request).
  const isEndingTurn = stateDisplay.autoPass === "turnBoundary" || stateDisplay.autoPass === "myNextTurn";
  const isResolvingStack = stateDisplay.autoPass === "stackResolving";
  // A stack window offers Resolve, and, during the viewer's own run, only when
  // the engine says that run waits on the viewer's pass; the run's cancel
  // stays beside it.
  const showsStackResolve =
    (mode === "priority-stack" && !isResolvingStack) || stackRunPause != null;
  const canActDuringAutoPass =
    mode === "combat-attackers" || mode === "combat-blockers";
  // The cancel control follows the engine's answer; a viewer it cannot cancel
  // for (the controlled seat) keeps the status as a plain note, not a button.
  // Without a published interaction the viewer's own request decides, as before.
  const turnCancelOffered = cancelSeatCount === null ? isEndingTurn : cancelSeatCount > 0 && !heldForResponse;
  const showCancelButton = !canActDuringAutoPass && (isResolvingStack || turnCancelOffered);
  const showAutoPassNote = !canActDuringAutoPass && isEndingTurn && !turnCancelOffered && !isResolvingStack;

  const actionPending = useMultiplayerStore((s) => s.actionPending);
  const actionBlocked = actionPending;
  const idle = mode === "hidden" && !isEndingTurn;
  const blocked = idle || actionBlocked;
  const panelClassName =
    "flex max-w-[min(32rem,calc(100vw-1.25rem))] flex-row flex-wrap items-center justify-end gap-1.5 rounded-[10px] border border-white/10 bg-slate-950/92 p-2 shadow-[0_12px_32px_rgba(15,23,42,0.45)] max-lg:portrait:w-full max-lg:portrait:max-w-none max-lg:portrait:flex-col max-lg:portrait:flex-nowrap max-lg:portrait:gap-1 max-lg:portrait:p-1.5 lg:max-w-none [@media(max-height:500px)]:gap-1 [@media(max-height:500px)]:p-1 [@media(max-height:500px)]:rounded-[8px] lg:w-full tight-rail:w-full tight-rail:gap-2 tight-rail:p-1.5";
  const primaryButtonClass = "min-w-[10.5rem] max-lg:portrait:w-full max-lg:portrait:!min-w-0 lg:min-w-[12rem] [@media(max-height:500px)]:!min-w-[5.5rem] [@media(max-height:500px)]:!min-h-7 [@media(max-height:500px)]:!px-2 [@media(max-height:500px)]:!py-0.5 [@media(max-height:500px)]:!text-[10px] touch-tablet:!min-h-11 tight-rail:!min-h-11 tight-rail:!min-w-[6rem] tight-rail:flex-1 tight-rail:!px-2 tight-rail:!text-xs tight-rail:leading-tight";
  const secondaryButtonClass = "min-w-[8rem] max-lg:portrait:w-full max-lg:portrait:!min-w-0 [@media(max-height:500px)]:!min-w-[4.5rem] [@media(max-height:500px)]:!min-h-7 [@media(max-height:500px)]:!px-2 [@media(max-height:500px)]:!py-0.5 [@media(max-height:500px)]:!text-[10px] touch-tablet:!min-h-11 tight-rail:!min-h-11 tight-rail:!min-w-[4.5rem] tight-rail:flex-1 tight-rail:!px-2 tight-rail:!text-xs tight-rail:leading-tight";

  const passTurnButton = (
    <button
      disabled={blocked || autoPassRefused}
      onClick={() => void dispatchPassTurn()}
      aria-describedby={passToEndTooltipId}
      className={cornerButtonClass("secondary", "secondary", blocked || autoPassRefused)}
    >
      <span className="flex items-center gap-1">
        {t("actionButton.pass")}
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="h-4 w-4 shrink-0" aria-hidden>
          <path fillRule="evenodd" d="M2 10a.75.75 0 0 1 .75-.75h12.59l-2.1-1.95a.75.75 0 1 1 1.02-1.1l3.5 3.25a.75.75 0 0 1 0 1.1l-3.5 3.25a.75.75 0 1 1-1.02-1.1l2.1-1.95H2.75A.75.75 0 0 1 2 10Z" clipRule="evenodd" />
        </svg>
      </span>
      <GameplayTooltip id={passToEndTooltipId} className="w-56">
        {t("actionButton.passToEndTooltip")}
      </GameplayTooltip>
    </button>
  );
  // While a Pass turn is held for a response the row stays an ordinary priority
  // window; this cancels the armed request (Enter does the same).
  const stopPassingButton = (
    <button
      disabled={actionBlocked}
      onClick={() => dispatchAction({ type: "CancelAutoPass" })}
      className={cornerButtonClass("stop", "secondary", actionBlocked)}
    >
      {t("actionButton.stopPassing")}
    </button>
  );
  const stackTurnControl = heldForResponse
    ? (cancelSeatCount ?? 0) > 0 ? stopPassingButton : null
    : isEndingTurn ? null : passTurnButton;
  // The second line of the pass button names what a press does and its key. The
  // key is hidden where there is no keyboard to press it on, and a button that
  // already reads "Pass Priority" does not say it twice.
  const passHint = (label: string) => (
    <span aria-hidden className="hidden text-[10px] font-medium opacity-80 [@media(min-height:501px)_and_(min-width:640px)]:block">
      {label !== t("advance.passPriority") && <span>{t("actionButton.passHint")}</span>}
      <span className="[@media(pointer:coarse)]:hidden">
        {label !== t("advance.passPriority") && " · "}
        {t("actionButton.spaceKey")}
      </span>
    </span>
  );

  const cancelAutoPassButton = (
    <button
      disabled={actionBlocked}
      onClick={() => dispatchAction({ type: "CancelAutoPass" })}
      className={cornerButtonClass(
        "stop",
        showsStackResolve && isResolvingStack ? "secondary" : "primary",
        actionBlocked,
        showsStackResolve && isResolvingStack
          ? "tight-rail:[@media(max-height:500px)]:!flex-[0_1_auto] tight-rail:[@media(max-height:500px)]:!whitespace-normal tight-rail:[@media(max-height:500px)]:!py-0"
          : "w-full [@media(max-height:500px)]:w-auto",
      )}
    >
      {isResolvingStack ? t("actionButton.resolvingStack") : t("actionButton.stopPassing")}
    </button>
  );

  return (
    <>
      <div className={panelClassName} data-action-button-panel>
        {mode === "combat-attackers" && (
          // The same stack as the pass controls: the lesser choice above, the
          // large button below.
          <div className={CORNER_STACK}>
            <div className={CORNER_ROW}>
              {selectedAttackers.length > 0 ? (
                <button
                  disabled={actionBlocked}
                  onClick={handleClearAttackers}
                  className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                >
                  {t("actionButton.clearAttackers")}
                </button>
              ) : (
                <button
                  disabled={actionBlocked}
                  onClick={() => handleSkipConfirm("attackers")}
                  className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                >
                  {skipArmed === "attackers"
                    ? t("actionButton.attackWithNoneConfirm")
                    : t("actionButton.attackWithNone")}
                </button>
              )}
            </div>
            {selectedAttackers.length > 0 ? (
              <button
                disabled={actionBlocked}
                onClick={handleConfirmAttackers}
                className={cornerButtonClass("resolve", "primary", actionBlocked)}
              >
                {t("actionButton.confirmAttackers", { count: selectedAttackers.length })}
              </button>
            ) : (
              <button
                disabled={actionBlocked}
                onClick={() => selectAllAttackers(validAttackerIds)}
                className={cornerButtonClass("resolve", "primary", actionBlocked)}
              >
                {t("actionButton.attackWithAll")}
              </button>
            )}
          </div>
        )}

        {mode === "combat-blockers" && (
          <>
            {blockerPairs.length > 0 ? (
              <>
                <button
                  disabled={actionBlocked}
                  onClick={handleConfirmBlockers}
                  className={gameButtonClass({ tone: "emerald", size: "md", disabled: actionBlocked, className: primaryButtonClass })}
                >
                  {t("actionButton.confirmBlockers", { count: blockerPairs.length })}
                </button>
                <button
                  disabled={actionBlocked}
                  onClick={handleClearBlockers}
                  className={gameButtonClass({ tone: "neutral", size: "md", disabled: actionBlocked, className: secondaryButtonClass })}
                >
                  {t("actionButton.resetBlocks")}
                </button>
              </>
            ) : (
              <button
                disabled={actionBlocked}
                onClick={() => handleSkipConfirm("blockers")}
                className={gameButtonClass({ tone: "slate", size: "md", disabled: actionBlocked, className: primaryButtonClass })}
              >
                {skipArmed === "blockers"
                  ? t("actionButton.blockWithNoneConfirm")
                  : t("actionButton.blockWithNone")}
              </button>
            )}
            {pendingBlocker !== null && (
              <div className="absolute bottom-full right-0 mb-3 whitespace-nowrap rounded-[8px] border border-cyan-300/25 bg-cyan-950/95 px-4 py-2 text-sm font-medium text-cyan-100 shadow-lg">
                {t("actionButton.selectAttackerForBlocker")}
              </div>
            )}
          </>
        )}

        {showsStackResolve && (
          <>
            {!isResolvingStack && canCompanionToHand && (
              <button
                disabled={actionBlocked}
                onClick={() => dispatchAction({ type: "CompanionToHand" })}
                className={gameButtonClass({ tone: "amber", size: "md", disabled: actionBlocked, className: secondaryButtonClass })}
              >
                {t("actionButton.companionToHand")}
              </button>
            )}
            {/* CR 116.2c: pay a continuous effect's printed termination cost.
                No timing gate — the engine offers this at any priority window
                for as long as the effect lives and the cost is payable. */}
            {!isResolvingStack && endContinuousEffectOffers.map((offer) => (
              <button
                key={offer.data.group}
                disabled={actionBlocked}
                onClick={() => dispatchAction(offer)}
                className={gameButtonClass({
                  tone: "amber",
                  size: "md",
                  disabled: actionBlocked,
                  className: secondaryButtonClass,
                })}
              >
                <span className="inline-flex items-center gap-1">
                  {t("actionButton.endContinuousEffect", { source: offer.data.source_name })}
                  <ManaCostSymbols cost={offer.data.cost} size="xs" />
                </span>
              </button>
            ))}
            <div className={CORNER_STACK}>
              <div className={`${CORNER_ROW} [@media(max-height:500px)]:flex-[2]`}>
                {stackTurnControl}
                {isResolvingStack ? cancelAutoPassButton : (
                  <button
                    disabled={actionBlocked}
                    onClick={() => {
                      void dispatchResolveAll(playerId);
                    }}
                    aria-describedby={resolveAllTooltipId}
                    className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                  >
                    {t("actionButton.resolveAll")}
                    <GameplayTooltip id={resolveAllTooltipId}>
                      {t("actionButton.resolveAllTooltip")}
                    </GameplayTooltip>
                  </button>
                )}
              </div>
              {/* CR 117.4: Resolve is the stack-window pass, so it follows the same
                  engine offer as the empty-stack button: a withheld offer
                  (`pass_destination: null`) leaves nothing to send. */}
              <button
                disabled={actionBlocked || passWithheld}
                onClick={() => dispatchAction({ type: "PassPriority" })}
                aria-describedby={resolveTooltipId}
                className={cornerButtonClass("resolve", "primary", actionBlocked || passWithheld, attentionClass)}
              >
                {t("actionButton.resolve")}
                {passHint(t("actionButton.resolve"))}
                <GameplayTooltip id={resolveTooltipId}>
                  {t("actionButton.resolveTooltip")}
                </GameplayTooltip>
              </button>
            </div>
          </>
        )}

        {(mode === "priority-empty" || idle) && !isEndingTurn && !isResolvingStack && (
          <>
            {canCompanionToHand && !idle && (
              <button
                disabled={actionBlocked}
                onClick={() => dispatchAction({ type: "CompanionToHand" })}
                className={gameButtonClass({ tone: "amber", size: "md", disabled: actionBlocked, className: secondaryButtonClass })}
              >
                {t("actionButton.companionToHand")}
              </button>
            )}
            {/* CR 116.2c: pay a continuous effect's printed termination cost.
                No timing gate — the engine offers this at any priority window
                for as long as the effect lives and the cost is payable. */}
            {!idle &&
              endContinuousEffectOffers.map((offer) => (
                <button
                  key={offer.data.group}
                  disabled={actionBlocked}
                  onClick={() => dispatchAction(offer)}
                  className={gameButtonClass({
                    tone: "amber",
                    size: "md",
                    disabled: actionBlocked,
                    className: secondaryButtonClass,
                  })}
                >
                  <span className="inline-flex items-center gap-1">
                    {t("actionButton.endContinuousEffect", {
                      source: offer.data.source_name,
                    })}
                    <ManaCostSymbols cost={offer.data.cost} size="xs" />
                  </span>
                </button>
              ))}
            {/* In idle (no priority), the "who/why" narration lives in
                TurnStatusLine — rendering a disabled "Waiting" button here too
                would duplicate it (and an empty/relabeled disabled control is
                worse for screen readers). So show the actionable button only
                when the local player actually has the priority window. */}
            <div className={CORNER_STACK}>
              <div className={CORNER_ROW}>{passTurnButton}</div>
              {!idle && (
                <button
                  disabled={blocked || passWithheld}
                  onClick={() => dispatchAction({ type: "PassPriority" })}
                  aria-describedby={priorityTooltipId}
                  className={cornerButtonClass(
                    destination?.type === "NextTurn" ? "nextTurn" : "step",
                    "primary",
                    blocked || passWithheld,
                    attentionClass,
                  )}
                >
                  {passLabel}
                  {passHint(passLabel)}
                  <GameplayTooltip id={priorityTooltipId}>
                    {t("actionButton.priorityTooltip")}
                  </GameplayTooltip>
                </button>
              )}
            </div>
          </>
        )}

        {showAutoPassNote && (
          <div
            role="status"
            className={`${primaryButtonClass} flex min-h-9 items-center justify-center gap-1.5 rounded-[8px] border border-amber-300/25 bg-amber-950/40 px-3 text-sm font-semibold text-amber-200`}
          >
            <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="h-4 w-4 animate-spin" aria-hidden>
              <path fillRule="evenodd" d="M15.312 11.424a5.5 5.5 0 0 1-9.201 2.466l-.312-.311h2.451a.75.75 0 0 0 0-1.5H4.5a.75.75 0 0 0-.75.75v3.75a.75.75 0 0 0 1.5 0v-2.033l.364.363a7 7 0 0 0 11.712-3.138.75.75 0 0 0-1.449-.39Zm-10.624-2.85a5.5 5.5 0 0 1 9.201-2.465l.312.31H11.75a.75.75 0 0 0 0 1.5h3.75a.75.75 0 0 0 .75-.75V3.42a.75.75 0 0 0-1.5 0v2.033l-.364-.364A7 7 0 0 0 3.074 8.227a.75.75 0 0 0 1.449.39l.165-.044Z" clipRule="evenodd" />
            </svg>
            {t("actionButton.autoPassing")}
          </div>
        )}
        {showCancelButton && !(showsStackResolve && isResolvingStack) && cancelAutoPassButton}
      </div>

      {showTargetPicker && (
        <AttackTargetPicker
          validTargets={validAttackTargets}
          validTargetsByAttacker={validAttackTargetsByAttacker}
          selectedAttackers={selectedAttackers}
          onConfirm={handleTargetPickerConfirm}
          onCancel={() => setShowTargetPicker(false)}
        />
      )}
    </>
  );
}

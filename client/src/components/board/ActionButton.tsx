import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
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
import { FocusScope } from "../ui/FocusScope.tsx";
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
  resolve: "[--corner-idle-fill:var(--color-emerald-600)] [--corner-edge:color-mix(in_oklab,var(--color-emerald-300)_50%,transparent)] [--corner-idle-ink:#c2c2c2] bg-[#006b48] text-white hover:bg-[#006f4a]",
  step: "[--corner-idle-fill:var(--color-blue-600)] [--corner-edge:color-mix(in_oklab,var(--color-blue-300)_50%,transparent)] [--corner-idle-ink:#a4a4a4] [--corner-hint-opacity:.92] bg-blue-600 text-white hover:bg-[#246ad6]",
  nextTurn: "[--corner-idle-fill:var(--color-amber-600)] [--corner-edge:color-mix(in_oklab,var(--color-amber-200)_60%,transparent)] [--corner-idle-ink:#c4c4c4] bg-[#934a00] text-white hover:bg-[#8c5500]",
  secondary: "[--corner-idle-fill:var(--color-slate-700)] [--corner-edge:color-mix(in_oklab,white_20%,transparent)] [--corner-idle-ink:#858891] bg-slate-700 text-slate-50 hover:bg-slate-600",
  stop: "[--corner-idle-fill:var(--color-orange-600)] [--corner-edge:color-mix(in_oklab,var(--color-orange-200)_60%,transparent)] [--corner-idle-ink:#a3a3a3] bg-[#cf3f00] text-white hover:bg-[#c65100]",
} as const;

const CORNER_SIZE = {
  primary: "corner-action-primary flex-col",
  secondary: "corner-action-secondary-button",
} as const;

function cornerButtonClass(
  tone: keyof typeof CORNER_TONE,
  size: keyof typeof CORNER_SIZE,
  disabled: boolean,
  className = "",
): string {
  return `corner-action-button group relative inline-flex min-w-0 cursor-pointer items-center justify-center rounded-lg border border-solid border-(--corner-edge) px-1.5 py-0.5 text-center font-semibold leading-tight [overflow-wrap:normal] transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60 focus-visible:ring-inset ${CORNER_TONE[tone]} ${CORNER_SIZE[size]}${disabled ? " pointer-events-none" : ""}${className ? ` ${className}` : ""}`;
}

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
  // The picker is portaled to the body, after every control in tab order, so it takes focus on open
  // and hands it back to the control that opened it.
  const pickerHost = useRef<HTMLDivElement>(null);
  const pickerReturn = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (showTargetPicker) pickerReturn.current = document.activeElement as HTMLElement | null;
  }, [showTargetPicker]);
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
  const showIdle = idle && !isResolvingStack && !showsStackResolve && !showCancelButton;
  const showStackPanel = showsStackResolve || (showIdle && stackLength > 0);
  const showEmptyPanel =
    (mode === "priority-empty" && !isEndingTurn && !isResolvingStack) || (showIdle && !showStackPanel);
  const showPriorityPanel = showStackPanel || showEmptyPanel;
  const primaryBlocked = (showStackPanel ? showIdle || actionBlocked : blocked) || passWithheld;
  const priorityLabel = showStackPanel ? t("actionButton.resolve") : passLabel;
  const priorityDescriptionId = showStackPanel ? resolveTooltipId : priorityTooltipId;

  const passWordList = t("actionButton.pass").split(" ");
  const passLast = passWordList.pop() ?? "";
  const passWords = { head: passWordList.length > 0 ? `${passWordList.join(" ")} ` : "", last: passLast };

  const passTurnButton = (
    <button
      disabled={blocked || autoPassRefused}
      onClick={showIdle ? undefined : () => void dispatchPassTurn()}
      aria-describedby={showIdle ? undefined : passToEndTooltipId}
      className={cornerButtonClass("secondary", "secondary", blocked || autoPassRefused, "corner-action-turn")}
    >
      <span>
        {passWords.head}
        {/* The arrow stays with the last word, so it never wraps onto a line alone. */}
        <span className="whitespace-nowrap">
          {passWords.last}
          <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="ml-[0.25em] inline-block size-3 align-text-bottom" aria-hidden>
            <path fillRule="evenodd" d="M2 10a.75.75 0 0 1 .75-.75h12.59l-2.1-1.95a.75.75 0 1 1 1.02-1.1l3.5 3.25a.75.75 0 0 1 0 1.1l-3.5 3.25a.75.75 0 1 1-1.02-1.1l2.1-1.95H2.75A.75.75 0 0 1 2 10Z" clipRule="evenodd" />
          </svg>
        </span>
      </span>
      {!showIdle && (
        <GameplayTooltip id={passToEndTooltipId} className="w-56">
          {t("actionButton.passToEndTooltip")}
        </GameplayTooltip>
      )}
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
  const turnControl = showStackPanel && heldForResponse
    ? (cancelSeatCount ?? 0) > 0 ? stopPassingButton : null
    : isEndingTurn ? null : passTurnButton;
  // Compact rails keep the tooltip as the accessible description, rather
  // than duplicating it in a second visible line.
  const priorityHint = (
    <span aria-hidden className="corner-action-hint text-[10px] font-medium opacity-[var(--corner-hint-opacity,0.8)]">
      {priorityLabel !== t("advance.passPriority") && <span>{t("actionButton.passHint")}</span>}
      <span className="[@media(pointer:coarse)]:hidden">
        {priorityLabel !== t("advance.passPriority") && " · "}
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
        showPriorityPanel ? "secondary" : "primary",
        actionBlocked,
      )}
    >
      {isResolvingStack ? t("actionButton.resolvingStack") : t("actionButton.stopPassing")}
    </button>
  );
  const autoPassNote = (
    <div
      role="status"
      className={`corner-action-button ${showPriorityPanel ? CORNER_SIZE.secondary : CORNER_SIZE.primary} flex min-w-0 !flex-row items-center justify-center gap-[3.5px] rounded-lg border border-amber-300/25 bg-amber-950/40 px-1.5 text-center font-semibold [overflow-wrap:normal] leading-tight text-amber-200`}
    >
      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="size-3 shrink-0 animate-spin" aria-hidden>
        <path fillRule="evenodd" d="M15.312 11.424a5.5 5.5 0 0 1-9.201 2.466l-.312-.311h2.451a.75.75 0 0 0 0-1.5H4.5a.75.75 0 0 0-.75.75v3.75a.75.75 0 0 0 1.5 0v-2.033l.364.363a7 7 0 0 0 11.712-3.138.75.75 0 0 0-1.449-.39Zm-10.624-2.85a5.5 5.5 0 0 1 9.201-2.465l.312.31H11.75a.75.75 0 0 0 0 1.5h3.75a.75.75 0 0 0 .75-.75V3.42a.75.75 0 0 0-1.5 0v2.033l-.364-.364A7 7 0 0 0 3.074 8.227a.75.75 0 0 0 1.449.39l.165-.044Z" clipRule="evenodd" />
      </svg>
      {t("actionButton.autoPassing")}
    </div>
  );

  const resolveAllButton = showStackPanel && !isResolvingStack ? (
    <button
      disabled={showIdle || actionBlocked}
      onClick={showIdle ? undefined : () => void dispatchResolveAll(playerId)}
      aria-describedby={showIdle ? undefined : resolveAllTooltipId}
      className={cornerButtonClass("secondary", "secondary", showIdle || actionBlocked)}
    >
      {t("actionButton.resolveAll")}
      {!showIdle && (
        <GameplayTooltip id={resolveAllTooltipId}>
          {t("actionButton.resolveAllTooltip")}
        </GameplayTooltip>
      )}
    </button>
  ) : null;
  const autoPassControl = showCancelButton ? cancelAutoPassButton : showAutoPassNote ? autoPassNote : null;
  const companionLabel = t("actionButton.companionToHand");
  const engineOffers = !showPriorityPanel || idle || isResolvingStack ? [] : [
    ...(canCompanionToHand ? [
      <button
        key="companion"
        disabled={actionBlocked}
        onClick={() => dispatchAction({ type: "CompanionToHand" })}
        className={cornerButtonClass("nextTurn", "secondary", actionBlocked, "corner-action-offer")}
        title={companionLabel}
      >
        <span className="corner-action-offer-label corner-action-offer-plain inline-flex min-w-0 items-center gap-0.5">
          <span className="corner-action-offer-text min-w-0">{companionLabel}</span>
        </span>
      </button>,
    ] : []),
    // CR 116.2c: pay a continuous effect's printed termination cost.
    // The engine offers this at any priority window while the effect lives and the cost is payable.
    ...endContinuousEffectOffers.map((offer) => {
      const label = t("actionButton.endContinuousEffect", { source: offer.data.source_name });
      return (
        <button
          key={offer.data.group}
          disabled={actionBlocked}
          onClick={() => dispatchAction(offer)}
          className={cornerButtonClass("nextTurn", "secondary", actionBlocked, "corner-action-offer")}
          title={label}
        >
          <span className="corner-action-offer-label inline-flex min-w-0 items-center gap-1">
            {/* Every offer is its own full-width row: the whole name wraps at spaces
                and the cost sits beside it, so neither is ever cut. */}
            <span className="corner-action-offer-text min-w-0">{label.replace(/\s+—$/, "\u00a0—")}</span>
            <ManaCostSymbols cost={offer.data.cost} size="xs" className="inline-flex shrink-0 items-center gap-0.5" />
          </span>
        </button>
      );
    }),
  ];

  return (
    <>
      <div className="corner-action-panel rounded-[9px] border border-white/10 bg-slate-950/92 shadow-[0_12px_32px_rgba(15,23,42,0.45)]" data-action-button-panel>
        {mode === "combat-attackers" && (
          <>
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
                onClick={() => handleSkipConfirm("attackers")}
                className={cornerButtonClass("secondary", "primary", actionBlocked)}
              >
                {skipArmed === "attackers"
                  ? t("actionButton.attackWithNoneConfirm")
                  : t("actionButton.attackWithNone")}
              </button>
            )}
            <div className="corner-action-secondary">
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
                  onClick={() => selectAllAttackers(validAttackerIds)}
                  className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                >
                  {t("actionButton.attackWithAll")}
                </button>
              )}
            </div>
          </>
        )}

        {mode === "combat-blockers" && (
          <>
            {blockerPairs.length > 0 ? (
              <>
                <button
                  disabled={actionBlocked}
                  onClick={handleConfirmBlockers}
                  className={cornerButtonClass("resolve", "primary", actionBlocked)}
                >
                  {t("actionButton.confirmBlockers", { count: blockerPairs.length })}
                </button>
                <div className="corner-action-secondary">
                  <button
                    disabled={actionBlocked}
                    onClick={handleClearBlockers}
                    className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                  >
                    {t("actionButton.resetBlocks")}
                  </button>
                </div>
              </>
            ) : (
              <button
                disabled={actionBlocked}
                onClick={() => handleSkipConfirm("blockers")}
                className={cornerButtonClass("secondary", "primary", actionBlocked)}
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

        {showPriorityPanel && (
          <>
            {engineOffers.length > 0 && <div className="corner-action-offers">{engineOffers}</div>}
            <button
              disabled={primaryBlocked}
              onClick={showIdle ? undefined : () => dispatchAction({ type: "PassPriority" })}
              aria-describedby={showIdle ? undefined : priorityDescriptionId}
              className={cornerButtonClass(
                showIdle ? "secondary" : showStackPanel ? "resolve" : destination?.type === "NextTurn" ? "nextTurn" : "step",
                "primary",
                primaryBlocked,
                attentionClass,
              )}
            >
              {showIdle ? t("playerLatency.waiting") : priorityLabel}
              {!showIdle && (
                <>
                  {priorityHint}
                  <GameplayTooltip id={priorityDescriptionId}>
                    {showStackPanel ? t("actionButton.resolveTooltip") : t("actionButton.priorityTooltip")}
                  </GameplayTooltip>
                </>
              )}
            </button>
            <div className="corner-action-secondary">
              {turnControl}
              {resolveAllButton}
              {autoPassControl}
            </div>
          </>
        )}

        {!showPriorityPanel && showAutoPassNote && autoPassNote}
        {!showPriorityPanel && showCancelButton && cancelAutoPassButton}
      </div>

      {/* The rail is a size container (layout containment), which would make this
          fixed full-screen picker fill the rail instead of the screen. */}
      {showTargetPicker && createPortal(
        <FocusScope active containerRef={pickerHost} returnFocusRef={pickerReturn} onEscape={() => setShowTargetPicker(false)}>
          {({ onKeyDown }) => (
            <div ref={pickerHost} tabIndex={-1} onKeyDown={onKeyDown} className="outline-none">
              <AttackTargetPicker
                validTargets={validAttackTargets}
                validTargetsByAttacker={validAttackTargetsByAttacker}
                selectedAttackers={selectedAttackers}
                onConfirm={handleTargetPickerConfirm}
                onCancel={() => setShowTargetPicker(false)}
              />
            </div>
          )}
        </FocusScope>,
        document.body,
      )}
    </>
  );
}

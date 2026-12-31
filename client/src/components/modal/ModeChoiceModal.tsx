import { AnimatePresence } from "framer-motion";
import { useCallback, useMemo, useState, type ReactElement } from "react";
import { useTranslation } from "react-i18next";

import type { ModalChoice, ModeUnavailableReason, WaitingFor } from "../../adapter/types.ts";

function unavailableReasonKey(reason: ModeUnavailableReason) {
  switch (reason) {
    case "AlreadyChosen":
      return "modeChoice.alreadyChosen" as const;
    case "NoLegalTarget":
      return "modeChoice.noLegalTargets" as const;
    case "Unavailable":
      return "modeChoice.unavailable" as const;
  }
}
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { DialogShell } from "./DialogShell.tsx";
import { PEEK_OPTION_CLEARANCE } from "./peekTabGeometry.ts";

export function ModeChoiceModal() {
  const { t } = useTranslation(["game", "common"]);
  const canActForWaitingState = useCanActForWaitingState();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const interactionId = useGameStore(
    (s) => s.viewerInteraction?.interactionIds?.[0] ?? s.viewerInteraction?.opportunities[0]?.interactionId,
  );
  const waitingForIdentity = useGameStore((s) => s.gameState?.derived?.waiting_for_identity);
  const dispatch = useGameDispatch();
  // Scope local picks to the engine's prompt occurrence identity so unrelated
  // snapshot refreshes (phase stops, chat, debug hand reveal) keep in-progress
  // picks, while a new prompt or close/reopen (including A -> null -> A) resets
  // synchronously without remounting DialogShell or breaking its AnimatePresence
  // exit animation.
  const promptKey: string | WaitingFor | null = interactionId ?? waitingForIdentity ?? waitingFor;
  const [selectionState, setSelectionState] = useState<{
    promptKey: string | WaitingFor | null;
    indices: number[];
  }>({ promptKey, indices: [] });
  if (selectionState.promptKey !== promptKey) {
    setSelectionState({ promptKey, indices: [] });
  }
  const selected = selectionState.promptKey === promptKey ? selectionState.indices : [];
  const clearSelected = useCallback(() => {
    setSelectionState({ promptKey, indices: [] });
  }, [promptKey]);

  const isModeChoice = waitingFor?.type === "ModeChoice" || waitingFor?.type === "AbilityModeChoice";
  const isAbilityMode = waitingFor?.type === "AbilityModeChoice";
  const modal: ModalChoice | null = isModeChoice ? waitingFor.data.modal : null;
  const sourceObjectId = !isModeChoice
    ? undefined
    : waitingFor.type === "AbilityModeChoice"
      ? waitingFor.data.source_id
      : waitingFor.data.pending_cast.object_id;
  const unavailableReasonByIndex = useMemo(() => {
    const map = new Map<number, ModeUnavailableReason>();
    if (isModeChoice && "unavailable_modes" in waitingFor.data) {
      for (const entry of waitingFor.data.unavailable_modes ?? []) {
        map.set(entry.index, entry.reason);
      }
    }
    return map;
  }, [isModeChoice, waitingFor]);
  const isMyChoice = isModeChoice && canActForWaitingState;

  // CR 700.2i: pawprint points-budget selection math. When `mode_pawprints` is
  // non-empty the modal is a budget modal: `max_choices` is the point budget
  // (Σ of chosen mode weights ≤ budget), NOT a mode count. The engine remains
  // the legality authority; this is pure display arithmetic over engine data.
  const pawprints = useMemo(() => modal?.mode_pawprints ?? [], [modal]);
  const isBudget = pawprints.length > 0;
  const budget = modal?.max_choices ?? 0;
  const spent = useMemo(
    () => (isBudget ? selected.reduce((sum, i) => sum + (pawprints[i] ?? 0), 0) : 0),
    [isBudget, selected, pawprints],
  );

  const toggleMode = useCallback(
    (index: number) => {
      if (unavailableReasonByIndex.has(index)) return;
      setSelectionState((state) => {
        const prev = state.promptKey === promptKey ? state.indices : [];
        if (!modal) return { promptKey, indices: prev };

        if (modal.allow_repeat_modes) {
          if (isBudget) {
            const spentPrev = prev.reduce((sum, i) => sum + (pawprints[i] ?? 0), 0);
            if (spentPrev + (pawprints[index] ?? 0) > budget) {
              return { promptKey, indices: prev };
            }
          } else if (prev.length >= modal.max_choices) {
            return { promptKey, indices: prev };
          }
          return { promptKey, indices: [...prev, index].sort((a, b) => a - b) };
        }

        if (prev.includes(index)) {
          return { promptKey, indices: prev.filter((value) => value !== index) };
        }
        if (isBudget) {
          const spentPrev = prev.reduce((sum, i) => sum + (pawprints[i] ?? 0), 0);
          if (spentPrev + (pawprints[index] ?? 0) > budget) {
            return { promptKey, indices: prev };
          }
        } else if (prev.length >= modal.max_choices) {
          return { promptKey, indices: prev };
        }
        return { promptKey, indices: [...prev, index].sort((a, b) => a - b) };
      });
    },
    [modal, unavailableReasonByIndex, isBudget, pawprints, budget, promptKey],
  );

  const handleConfirm = useCallback(() => {
    if (!modal) return;
    const indices = [...selected].sort((a, b) => a - b);
    if (indices.length < modal.min_choices) return;
    if (isBudget) {
      const spentSum = indices.reduce((sum, i) => sum + (pawprints[i] ?? 0), 0);
      if (spentSum > modal.max_choices) return;
    } else if (indices.length > modal.max_choices) {
      return;
    }
    dispatch({ type: "SelectModes", data: { indices } });
    clearSelected();
  }, [modal, selected, dispatch, isBudget, pawprints, clearSelected]);

  const handleCancel = useCallback(() => {
    void dispatch({ type: "CancelCast" });
    clearSelected();
  }, [dispatch, clearSelected]);

  const isOpen = isModeChoice && isMyChoice && modal != null;
  let dialog: ReactElement | null = null;
  if (isOpen) {
    const canConfirm =
      selected.length >= modal.min_choices &&
      (isBudget ? spent <= budget : selected.length <= modal.max_choices);
    // A pawprint budget modal (budget 5, min weight 1) is never a single-choice
    // dispatch; only a genuine 1-of-1 count modal collapses to immediate dispatch.
    const isSingleChoice = !isBudget && modal.min_choices === 1 && modal.max_choices === 1;
    const canAdd = (index: number) => !isBudget || spent + (pawprints[index] ?? 0) <= budget;

    // CR 602.2b + CR 603.3c: an activated modal ability's mode is chosen while it
    // is being activated, so the UI offers Cancel; a triggered ability's mode is
    // announced as it goes on the stack. Read engine-provided is_activated — no
    // game-state inference here.
    const isActivatedAbilityMode =
      waitingFor?.type === "AbilityModeChoice" && waitingFor.data.is_activated === true;
    const canCancel = !isAbilityMode || isActivatedAbilityMode;

    const chooseLabel =
      modal.min_choices === modal.max_choices
        ? t("modeChoice.chooseExact", { count: modal.min_choices })
        : t("modeChoice.chooseRange", { min: modal.min_choices, max: modal.max_choices });

    const showFooter = !isSingleChoice || canCancel;
    const footer = showFooter ? (
      <div className="dialog-actions flex flex-col gap-3 sm:flex-row sm:justify-end">
        {!isSingleChoice && (
          <button
            onClick={handleConfirm}
            disabled={!canConfirm}
            className={`min-h-11 rounded-[16px] px-6 py-2 font-semibold transition ${
              canConfirm
                ? "bg-cyan-500 text-slate-950 shadow-[0_14px_34px_rgba(6,182,212,0.28)] hover:bg-cyan-400"
                : "cursor-not-allowed border border-white/8 bg-white/5 text-slate-500"
            }`}
          >
            {isBudget
              ? t("modeChoice.confirmBudget", { spent, budget })
              : t("modeChoice.confirm", { selected: selected.length, count: modal.max_choices })}
          </button>
        )}
        {!isSingleChoice && selected.length > 0 && (
          <button
            onClick={clearSelected}
            className="min-h-11 rounded-[16px] border border-white/8 bg-white/5 px-6 py-2 font-semibold text-slate-200 transition hover:bg-white/8"
          >
            {t("modeChoice.clear")}
          </button>
        )}
        {canCancel && (
          <button
            onClick={handleCancel}
            className="min-h-11 rounded-[16px] border border-white/8 bg-white/5 px-6 py-2 font-semibold text-slate-200 transition hover:bg-white/8"
          >
            {t("common:actions.cancel")}
          </button>
        )}
      </div>
    ) : undefined;

    dialog = (
      <DialogShell
        key="mode-choice"
        eyebrow={isAbilityMode ? t("modeChoice.eyebrowAbility") : t("modeChoice.eyebrowSpell")}
        title={chooseLabel}
        subtitle={t("modeChoice.subtitle")}
        size="md"
        footer={footer}
        previewObjectId={sourceObjectId}
      >
        {/* The peek tab beside a touch screen's dialog reaches into its card: it is 2.25rem wide, hangs 12px
            out and adds 4px of touch area. The mode rows end short of it (28px at the default font). A
            dialog that fills the screen leaves the tab less room to hang out, so it can reach a few px
            further in. */}
        <div className={`px-3 py-3 lg:px-5 lg:py-5 ${PEEK_OPTION_CLEARANCE}`}>
          <div className="flex flex-col gap-2">
            {modal.mode_descriptions.map((desc, index) => {
              const count = selected.filter((value) => value === index).length;
              const isSelected = count > 0;
              const weight = pawprints[index] ?? 0;
              // CR 700.2i: a budget mode that no longer fits the remaining budget
              // is greyed like an unavailable mode (unless it's already selected in
              // a non-repeat modal, where the row toggles it back off).
              const budgetBlocked = isBudget && !canAdd(index) && !(isSelected && !modal.allow_repeat_modes);
              const unavailableReason = unavailableReasonByIndex.get(index);
              const isDisabled = unavailableReason !== undefined || budgetBlocked;
              return (
                <button
                  key={index}
                  disabled={isDisabled}
                  onClick={() => {
                    if (isDisabled) return;
                    if (isSingleChoice) {
                      dispatch({ type: "SelectModes", data: { indices: [index] } });
                      clearSelected();
                    } else {
                      toggleMode(index);
                    }
                  }}
                  className={`rounded-[16px] border px-4 py-3 text-left transition ${
                    isDisabled
                      ? "cursor-not-allowed border-white/5 bg-white/3 opacity-40"
                      : isSelected
                        ? "border-cyan-300/60 bg-cyan-500/12 ring-1 ring-cyan-400/40"
                        : "border-white/8 bg-white/5 hover:bg-white/8 hover:ring-1 hover:ring-cyan-400/30"
                  }`}
                >
                  {isBudget && weight > 0 && (
                    <span className="mr-2 inline-flex items-center justify-center rounded-full bg-amber-300/20 px-2 py-0.5 text-xs font-semibold text-amber-100">
                      {"{P}".repeat(weight)}
                    </span>
                  )}
                  <span className={`font-semibold ${isDisabled ? "text-slate-500" : "text-white"}`}>{desc}</span>
                  {unavailableReason !== undefined && (
                    <span className="ml-2 text-xs text-slate-500">{t(unavailableReasonKey(unavailableReason))}</span>
                  )}
                  {count > 0 && (
                    <span className="ml-2 inline-flex min-w-6 items-center justify-center rounded-full bg-cyan-300/20 px-2 py-0.5 text-xs font-semibold text-cyan-100">
                      {count}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>
      </DialogShell>
    );
  }

  return <AnimatePresence>{dialog}</AnimatePresence>;
}

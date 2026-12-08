import { useCallback, useRef, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import type { CombatDamageAssignmentMode, GameAction, WaitingFor } from "../../adapter/types.ts";
import { dispatchActionWithOutcome, reportActionError } from "../../game/dispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { assertNever } from "../../utils/assertNever.ts";
import { ChoiceOverlay, ConfirmButton } from "../modal/ChoiceOverlay.tsx";
import { StepperRow, type StepperShortcut } from "../modal/StepperRow.tsx";
import { gameButtonClass } from "../ui/buttonStyles.ts";

type AssignCombatDamage = Extract<WaitingFor, { type: "AssignCombatDamage" }>;
type AssignBlockerDamage = Extract<WaitingFor, { type: "AssignBlockerDamage" }>;

const normalAssignmentModes: readonly CombatDamageAssignmentMode[] = ["Normal"];
const assignmentModeLabels = {
  Normal: "combat.assignDamageNormally",
  AsThoughUnblocked: "combat.assignDamageAsThoughUnblocked",
} as const satisfies Record<CombatDamageAssignmentMode, string>;

/** Resolves object ids to display name + P/T from engine-provided state. */
function useObjectNamer() {
  const objects = useGameStore((s) => s.gameState?.objects);
  const getName = (id: number): string => objects?.[String(id)]?.name ?? `Object ${id}`;
  const getStats = (id: number): string => {
    const obj = objects?.[String(id)];
    if (obj?.power == null || obj?.toughness == null) return "";
    return `${obj.power}/${obj.toughness}`;
  };
  return { getName, getStats };
}

/**
 * Submits a damage division once and hides the modal while it is in flight.
 * The engine validator is authoritative and may refuse a draft the modal's
 * advisory gate allowed; a refusal reports the engine's error and shows the
 * modal again with the draft intact. Any other outcome leaves it hidden: the
 * division was applied, or the prompt it answered has moved on.
 */
function useDivisionSubmit() {
  const [submitted, setSubmitted] = useState(false);
  const submittedRef = useRef(false);
  const submit = useCallback((action: GameAction) => {
    if (submittedRef.current) return;
    submittedRef.current = true;
    setSubmitted(true);
    void dispatchActionWithOutcome(action).then((outcome) => {
      switch (outcome.status) {
        case "refused":
          reportActionError(outcome.error, action);
          submittedRef.current = false;
          setSubmitted(false);
          return;
        case "applied":
        case "superseded":
          return;
        default:
          return assertNever(outcome);
      }
    });
  }, []);
  return { submitted, submit };
}

/**
 * The shortcuts every damage-division row carries: "assign the rest here" and
 * "clear". Both are input arithmetic only (`row += remaining`, `row = 0`);
 * CR 702.19b legality stays with the engine validator and the modal's existing
 * advisory gate.
 */
function damageShortcuts(
  t: TFunction<"game">,
  target: string,
  value: number,
  remaining: number,
  setValue: (value: number) => void,
): StepperShortcut[] {
  return [
    {
      key: "remaining",
      label: t("combat.assignRemainingButton", { amount: remaining }),
      ariaLabel: t("combat.assignRemainingTo", { count: remaining, target }),
      onClick: () => setValue(value + remaining),
      disabled: remaining <= 0,
    },
    {
      key: "clear",
      label: t("combat.clearButton"),
      ariaLabel: t("combat.clearDamageFor", { target }),
      onClick: () => setValue(0),
      disabled: value <= 0,
    },
  ];
}

/**
 * The modal's advisory Confirm gate. The engine validator is authoritative and
 * may refuse a draft this gate allows; `useDivisionSubmit` recovers from that.
 */
function draftIsConfirmable(
  data: AssignCombatDamage["data"],
  normalTotal: number,
  amounts: readonly number[],
  trampleDamage: number,
  controllerDamage: number,
): boolean {
  const isOverPw = data.trample === "OverPlaneswalkers" && data.pw_controller != null;
  const blockerTotal = amounts.reduce((acc, n) => acc + n, 0);
  const total = blockerTotal + trampleDamage + controllerDamage;
  // CR 702.19b: Lethal-to-all-blockers is a precondition only for assigning
  // excess to the defending player/planeswalker, not an unconditional constraint.
  // When trampleDamage and controllerDamage are both 0 the player is freely
  // dividing all damage among blockers, so any split is legal.
  const trampleLethalMet = data.trample == null ||
    (trampleDamage === 0 && controllerDamage === 0) ||
    data.blockers.every((b, i) => amounts[i] >= b.lethal_minimum);
  // CR 702.19c: Must assign at least PW loyalty before controller spillover.
  const loyaltyMet = !isOverPw || controllerDamage === 0 ||
    trampleDamage >= (data.pw_loyalty ?? 0);
  return total === normalTotal && trampleLethalMet && loyaltyMet;
}

export function DamageAssignmentModal({ data }: { data: AssignCombatDamage["data"] }) {
  const { t } = useTranslation("game");
  const { submitted, submit } = useDivisionSubmit();
  const { getName, getStats } = useObjectNamer();

  // CR 506.4c: the engine publishes each attacker's live attack target; an
  // attacker whose planeswalker or battle left combat has no entry.
  const attackTarget = useGameStore(
    (s) => s.gameState?.derived?.attack_targets?.[String(data.attacker_id)],
  );
  // The engine supplies the complete one-tap draft for this prompt.
  const suggestion = useGameStore((s) => s.gameState?.derived?.combat_damage_suggestion);
  const normalTotal = useGameStore((s) => {
    const deliveredTotal = s.gameState?.derived?.combat_damage_normal_total;
    if (deliveredTotal !== undefined) return deliveredTotal;

    for (const { response, surfaces } of s.viewerInteraction?.opportunities ?? []) {
      if (response.type !== "schema") continue;
      const { spec } = response.data;
      if (spec.type !== "assignDamage" || !surfaces.some((surface) =>
        surface.type === "object" && surface.data.role === "source" &&
        surface.data.reference === String(data.attacker_id)
      )) continue;
      return spec.data.total;
    }
    return undefined;
  });
  const lethalFirstTitle = t("combat.lethalFirstTitle");

  const modes = data.assignment_modes ?? normalAssignmentModes;
  const [mode, setMode] = useState<CombatDamageAssignmentMode | undefined>(
    () => modes.includes("Normal") ? "Normal" : modes[0],
  );
  const [amounts, setAmounts] = useState<number[]>(() =>
    data.blockers.map(() => 0),
  );
  const [trampleDamage, setTrampleDamage] = useState(0);
  const [controllerDamage, setControllerDamage] = useState(0);

  const isOverPw = data.trample === "OverPlaneswalkers" && data.pw_controller != null;
  const blockerTotal = amounts.reduce((acc, n) => acc + n, 0);
  const total = blockerTotal + trampleDamage + controllerDamage;
  const showSplit = mode === "Normal" && normalTotal !== undefined && normalTotal > 0;
  const remaining = showSplit ? normalTotal - total : 0;
  const isValid = mode !== undefined && modes.includes(mode) &&
    (mode !== "Normal" || (normalTotal !== undefined &&
      (!showSplit || draftIsConfirmable(data, normalTotal, amounts, trampleDamage, controllerDamage))));
  // The engine's suggestion is available when the normal split form can confirm it.
  const suggestedAmounts = showSplit && suggestion &&
    data.blockers.map(({ blocker_id }) =>
      suggestion.assignments.find(([id]) => id === blocker_id)?.[1] ?? 0);
  const suggestedDraft = showSplit && suggestion && suggestedAmounts &&
    draftIsConfirmable(data, normalTotal, suggestedAmounts, suggestion.trample_damage, suggestion.controller_damage)
    ? { amounts: suggestedAmounts, trample: suggestion.trample_damage, controller: suggestion.controller_damage }
    : undefined;
  // CR 702.19b: ordinary trample's excess goes to whatever the creature is
  // attacking, so the row names the engine-reported planeswalker or battle.
  const trampleLabel = isOverPw
    ? t("combat.planeswalkerLoyalty", { loyalty: data.pw_loyalty ?? 0 })
    : attackTarget && attackTarget.type !== "Player"
      ? t("combat.attackTargetTrample", { name: getName(attackTarget.data) })
      : t("combat.defendingPlayerTrample");
  const controllerLabel = t("combat.pwControllerTrample");

  const setAmount = useCallback((index: number, value: number) => {
    setAmounts((prev) => {
      const next = [...prev];
      next[index] = Math.max(0, value);
      return next;
    });
  }, []);

  const handleConfirm = useCallback(() => {
    if (!isValid) return;
    const action: Extract<GameAction, { type: "AssignCombatDamage" }> = {
      type: "AssignCombatDamage",
      data: {
        mode,
        assignments: showSplit ? data.blockers.map((b, i) => [b.blocker_id, amounts[i]]) : [],
        trample_damage: showSplit ? trampleDamage : 0,
        controller_damage: showSplit ? controllerDamage : 0,
      },
    };
    submit(action);
  }, [submit, data.blockers, amounts, trampleDamage, controllerDamage, isValid, mode, showSplit]);

  if (submitted) return null;

  return (
    <ChoiceOverlay
      title={mode === "Normal" && normalTotal === 0
        ? t("combat.noDamageToAssignTitle")
        : mode === "AsThoughUnblocked" || normalTotal === undefined
          ? t("combat.assignDamageButton")
          : t("combat.assignDamageTitle", { amount: normalTotal })}
      subtitle={showSplit
        ? t("combat.assignDamageSubtitle", { name: getName(data.attacker_id), remaining })
        : getName(data.attacker_id)}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!isValid} label={t("combat.assignDamageButton")} />}
    >
      {modes.length > 1 && (
        <fieldset className="mb-4 space-y-1">
          <legend className="text-sm font-medium text-gray-200">{t("combat.damageAssignmentMode")}</legend>
          {modes.map((offered) => (
            <label key={offered} className="flex min-h-11 cursor-pointer items-center gap-3 text-sm text-gray-200">
              <input
                type="radio"
                name="combat-damage-assignment-mode"
                checked={mode === offered}
                onChange={() => setMode(offered)}
              />
              {t(assignmentModeLabels[offered])}
            </label>
          ))}
        </fieldset>
      )}
      {showSplit && (
        <div className="mb-4 space-y-3">
          {suggestedDraft && (
            <button
              className={gameButtonClass({
                tone: "neutral",
                size: "xs",
                className: "!min-h-11 min-w-11",
              })}
              aria-label={lethalFirstTitle}
              title={lethalFirstTitle}
              onClick={() => {
                setAmounts(suggestedDraft.amounts);
                setTrampleDamage(suggestedDraft.trample);
                setControllerDamage(suggestedDraft.controller);
              }}
            >
              {t("combat.lethalFirstButton")}
            </button>
          )}
          {data.blockers.map((blocker, i) => {
            const isLethal = amounts[i] >= blocker.lethal_minimum;
            const stats = getStats(blocker.blocker_id);
            const name = getName(blocker.blocker_id);
            return (
              <StepperRow
                key={blocker.blocker_id}
                value={amounts[i]}
                onDecrement={() => setAmount(i, amounts[i] - 1)}
                onIncrement={() => setAmount(i, amounts[i] + 1)}
                decrementDisabled={amounts[i] <= 0}
                incrementDisabled={remaining <= 0}
                decrementLabel="−"
                incrementLabel="+"
                shortcuts={[
                  {
                    key: "lethal",
                    label: t("combat.lethalButton"),
                    ariaLabel: t("combat.assignLethalTo", { target: name }),
                    onClick: () => setAmount(i, Math.min(blocker.lethal_minimum, amounts[i] + remaining)),
                    disabled: isLethal || remaining <= 0,
                  },
                  ...damageShortcuts(t, name, amounts[i], remaining, (value) => setAmount(i, value)),
                ]}
              >
                <span className="text-sm font-medium text-gray-200">
                  {name}
                </span>
                {stats && (
                  <span className="rounded bg-gray-700/80 px-1.5 py-0.5 text-xs font-medium text-gray-400">
                    {stats}
                  </span>
                )}
                <span className="text-xs text-gray-500">
                  {t("combat.lethalLabel", { amount: blocker.lethal_minimum })}
                </span>
                {isLethal && (
                  <span className="rounded bg-red-700/80 px-1.5 py-0.5 text-xs font-bold text-red-100">
                    {t("combat.lethalBadge")}
                  </span>
                )}
              </StepperRow>
            );
          })}

          {data.trample != null && (
            <StepperRow
              value={trampleDamage}
              valueClassName="text-amber-200"
              ringClassName="ring-1 ring-amber-600/40"
              onDecrement={() => setTrampleDamage(Math.max(0, trampleDamage - 1))}
              onIncrement={() => setTrampleDamage(trampleDamage + 1)}
              decrementDisabled={trampleDamage <= 0}
              incrementDisabled={remaining <= 0}
              decrementLabel="−"
              incrementLabel="+"
              shortcuts={damageShortcuts(t, trampleLabel, trampleDamage, remaining, setTrampleDamage)}
            >
              <span className="text-sm font-medium text-amber-300">
                {trampleLabel}
              </span>
            </StepperRow>
          )}

          {isOverPw && (
            <StepperRow
              value={controllerDamage}
              valueClassName="text-purple-200"
              ringClassName="ring-1 ring-purple-600/40"
              onDecrement={() => setControllerDamage(Math.max(0, controllerDamage - 1))}
              onIncrement={() => setControllerDamage(controllerDamage + 1)}
              decrementDisabled={controllerDamage <= 0}
              incrementDisabled={remaining <= 0}
              decrementLabel="−"
              incrementLabel="+"
              shortcuts={damageShortcuts(t, controllerLabel, controllerDamage, remaining, setControllerDamage)}
            >
              <span className="text-sm font-medium text-purple-300">
                {controllerLabel}
              </span>
            </StepperRow>
          )}
        </div>
      )}
    </ChoiceOverlay>
  );
}

/**
 * CR 510.1d + CR 702.22k: the active player divides a blocking creature's
 * combat damage among the attackers it's blocking (free division — no lethal
 * ordering, no trample). Surfaced when the blocker is blocking a banded
 * attacker. Reuses the same division chrome as the attacker modal.
 */
export function BlockerDamageAssignmentModal({ data }: { data: AssignBlockerDamage["data"] }) {
  const { t } = useTranslation("game");
  const { submitted, submit } = useDivisionSubmit();
  const { getName, getStats } = useObjectNamer();

  const [amounts, setAmounts] = useState<number[]>(() => data.attackers.map(() => 0));

  const total = amounts.reduce((acc, n) => acc + n, 0);
  const remaining = data.total_damage - total;
  // CR 510.1e: the only legality constraint on blocker division is that the
  // assigned total equals the blocker's power (no per-target lethal minimum).
  const isValid = total === data.total_damage;

  const setAmount = useCallback((index: number, value: number) => {
    setAmounts((prev) => {
      const next = [...prev];
      next[index] = Math.max(0, value);
      return next;
    });
  }, []);

  const handleConfirm = useCallback(() => {
    if (!isValid) return;
    const assignments: [number, number][] = data.attackers.map((id, i) => [id, amounts[i]]);
    submit({ type: "AssignBlockerDamage", data: { assignments } });
  }, [submit, data.attackers, amounts, isValid]);

  if (submitted) return null;

  return (
    <ChoiceOverlay
      title={t("combat.assignDamageTitle", { amount: data.total_damage })}
      subtitle={t("combat.assignDamageSubtitle", { name: getName(data.blocker_id), remaining })}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!isValid} label={t("combat.assignDamageButton")} />}
    >
      <div className="mb-4 space-y-3">
        {data.attackers.map((attackerId, i) => {
          const stats = getStats(attackerId);
          const name = getName(attackerId);
          return (
            <StepperRow
              key={attackerId}
              value={amounts[i]}
              onDecrement={() => setAmount(i, amounts[i] - 1)}
              onIncrement={() => setAmount(i, amounts[i] + 1)}
              decrementDisabled={amounts[i] <= 0}
              incrementDisabled={remaining <= 0}
              decrementLabel="−"
              incrementLabel="+"
              shortcuts={damageShortcuts(t, name, amounts[i], remaining, (value) => setAmount(i, value))}
            >
              <span className="text-sm font-medium text-gray-200">
                {name}
              </span>
              {stats && (
                <span className="rounded bg-gray-700/80 px-1.5 py-0.5 text-xs font-medium text-gray-400">
                  {stats}
                </span>
              )}
            </StepperRow>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

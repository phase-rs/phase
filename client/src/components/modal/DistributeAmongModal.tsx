import { useCallback, useEffect, useMemo, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import type {
  AmountAssignmentControls,
  DamageRow,
  DistributionScope,
  DistributionUnit,
  GameObject,
  TargetRef,
  WaitingFor,
} from "../../adapter/types.ts";
import { dispatchInteraction } from "../../game/dispatch.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { getAmountAssignmentControls } from "../../services/engineRuntime.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getAmountAssignmentView } from "../../viewmodel/gameStateView.ts";
import { ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";
import { StepperRow } from "./StepperRow.tsx";
import { targetLabel } from "./targetRef.ts";
import { formatCounterType } from "../../viewmodel/cardProps.ts";

type DistributeAmong = Extract<WaitingFor, { type: "DistributeAmong" }>;

function unitLabel(unit: DistributionUnit, t: TFunction<"game">): string {
  if (unit.type === "Counters")
    return t("distributeAmong.unitCounter", { counter: formatCounterType(unit.data) });
  if (unit.type === "Prevention") return t("distributeAmong.unitPrevention");
  return unit.type === "Damage"
    ? t("distributeAmong.unitDamage")
    : t("distributeAmong.unitLife");
}

export function DistributeAmongModal({ data }: { data: DistributeAmong["data"] }) {
  if (data.scope?.type === "DamageReplacement") {
    return <DamageAllocation total={data.total} {...data.scope.data} />;
  }
  return <OrdinaryDistribution data={data} />;
}

function damageTarget(
  target: TargetRef,
  objects: Record<string, GameObject> | undefined,
  t: TFunction<"game">,
): string {
  if ("Player" in target) return targetLabel(target, objects);
  const id = target.Object;
  const name = objects?.[id]?.name;
  return name ? t("damageReplacement.object", { name, id }) : t("priorZoneChoices.object", { id });
}

export function DamageDestination({ destination }: { destination: TargetRef }) {
  const { t } = useTranslation("game");
  const objects = useGameStore((s) => s.gameState?.objects);
  return (
    <span className="block text-sm font-semibold text-cyan-200">
      {t("damageReplacement.destination", { target: damageTarget(destination, objects, t) })}
    </span>
  );
}

// CR 614.9: show every original recipient and the shared redirect path for a hit.
export function DamageRowLabel({ row }: { row: DamageRow }) {
  const { t } = useTranslation("game");
  const objects = useGameStore((s) => s.gameState?.objects);
  const objectLabel = (id: number) => damageTarget({ Object: id }, objects, t);
  const origins = [row.origin, ...(row.additional_origins ?? [])];
  return (
    <span className="block text-xs text-gray-300">
      <span className="block text-sm font-medium text-white">
        {t("damageReplacement.hit", {
          occurrence: row.occurrence, recipient: damageTarget(row.recipient, objects, t),
        })}
      </span>
      <span className="block">
        {t("damageReplacement.amount", {
          incoming: row.incoming, max: row.max,
          source: row.source == null ? t("damageReplacement.unknownSource") : objectLabel(row.source),
        })}
      </span>
      {origins.map((origin, index) => (
        <span key={index} className="block">
          {t("damageReplacement.origin", { target: damageTarget(origin, objects, t) })}
        </span>
      ))}
      {row.via.length > 0 && (
        <span className="block">{t("damageReplacement.via", { path: row.via.map(objectLabel).join(" → ") })}</span>
      )}
    </span>
  );
}

type Allocation = Extract<DistributionScope, { type: "DamageReplacement" }>["data"] & { total: number };

function DamageAllocation(props: Allocation) {
  const viewer = useGameStore((s) => s.viewerInteraction);
  const assignment = useMemo(() => getAmountAssignmentView(viewer), [viewer]);
  if (!viewer?.canSubmit || viewer.waitingForKind.code !== "assignAmounts") return null;
  if (!assignment || assignment.exactTotal !== props.total || assignment.rows.length !== props.rows.length) {
    return null;
  }

  // The engine pairs each choice with a hit by position, including repeated
  // recipients. Don't attach controls from an unrelated assignment view.
  const aligned = assignment.rows.every(({ max, object, counter }, index) => {
    const { recipient, max: limit } = props.rows[index];
    if (counter || max !== limit) return false;
    return !object || (object.role === "damageTarget"
      && "Object" in recipient && object.reference === String(recipient.Object));
  });
  if (!aligned) return null;

  return <DamageStepper key={assignment.interactionId} {...props} assignment={assignment} />;
}

function DamageStepper({ total, destination, rows, assignment }: Allocation & {
  assignment: NonNullable<ReturnType<typeof getAmountAssignmentView>>;
}) {
  const { t } = useTranslation("game");
  const { t: multiplayer } = useTranslation("multiplayer");
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [amounts, setAmounts] = useState<Record<string, number>>({});
  const request = useMemo(() => assignment.rows.map(
    ({ choiceId, max }): [number, number] => [max, amounts[choiceId] ?? 0],
  ), [assignment, amounts]);
  const [projection, setProjection] = useState<{
    request: typeof request;
    controls: AmountAssignmentControls | null;
  }>();
  const controls = projection?.request === request ? projection.controls : undefined;
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    void getAmountAssignmentControls(request, total)
      .then((controls) => {
        if (active) setProjection({ request, controls });
      })
      .catch(() => {
        if (active) setProjection({ request, controls: null });
      });
    return () => { active = false; };
  }, [request, total, attempt]);

  function confirm() {
    if (controls === null) {
      setProjection(undefined);
      setAttempt((previous) => previous + 1);
      return;
    }
    if (!controls?.exactConfirmable) return;
    const assignments = assignment.rows.flatMap(({ choiceId }) => {
      const amount = amounts[choiceId] ?? 0;
      return amount > 0 ? [{ choiceId, amount }] : [];
    });
    void dispatchInteraction({
      interactionId: assignment.interactionId,
      response: { type: "assignAmounts", data: { assignments } },
    }).catch(() => undefined);
  }

  return (
    <ChoiceOverlay
      title={t("damageReplacement.redirect", { total })}
      subtitle={controls?.remaining == null ? undefined : t("damageReplacement.remaining", { remaining: controls.remaining })}
      maxWidthClassName="max-w-xl"
      footer={
        <ConfirmButton
          onClick={confirm}
          disabled={controls !== null && !controls?.exactConfirmable}
          label={controls === null ? multiplayer("connectionToast.retry") : undefined}
        />
      }
    >
      <div className="mb-4 space-y-3">
        <DamageDestination destination={destination} />
        {rows.map((row, index) => {
          const { choiceId } = assignment.rows[index];
          const value = amounts[choiceId] ?? 0;
          const flags = controls?.rows[index];
          const label = t("damageReplacement.hit", {
            occurrence: row.occurrence, recipient: damageTarget(row.recipient, objects, t),
          });
          return (
            <StepperRow
              key={choiceId}
              hoverProps={"Object" in row.recipient ? hoverProps(row.recipient.Object) : undefined}
              value={value}
              decrementLabel="−"
              incrementLabel="+"
              decrementAriaLabel={`− ${label}`}
              incrementAriaLabel={`+ ${label}`}
              onDecrement={() => setAmounts({ ...amounts, [choiceId]: value - 1 })}
              onIncrement={() => setAmounts({ ...amounts, [choiceId]: value + 1 })}
              decrementDisabled={!flags?.canDecrement}
              incrementDisabled={!flags?.canIncrement}
            >
              <DamageRowLabel row={row} />
            </StepperRow>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

function OrdinaryDistribution({ data }: { data: DistributeAmong["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  // One amount per target index; initialize with 0 each.
  const [amounts, setAmounts] = useState<number[]>(() =>
    data.targets.map(() => 0),
  );

  // CR 608.2d: a resolution-time division is among ANY number of the
  // candidates (unchosen ones stay at 0); an announce-time division (CR 601.2d)
  // gives every target at least one. This only mirrors the engine-provided
  // scope for the confirm gate — the engine validator is authoritative.
  const anyNumber = data.scope?.type === "ResolutionCandidates";
  const total = amounts.reduce((acc, n) => acc + n, 0);
  const remaining = data.total - total;
  const isValid =
    total === data.total &&
    (anyNumber ? amounts.some((n) => n > 0) : amounts.every((n) => n >= 1));

  const setAmount = useCallback((index: number, value: number) => {
    setAmounts((prev) => {
      const next = [...prev];
      next[index] = Math.max(0, value);
      return next;
    });
  }, []);

  const handleConfirm = useCallback(() => {
    if (!isValid) return;
    const assigned: [TargetRef, number][] = data.targets.map((target, i) => [
      target,
      amounts[i],
    ]);
    const distribution = anyNumber ? assigned.filter(([, n]) => n > 0) : assigned;
    dispatch({ type: "DistributeAmong", data: { distribution } });
  }, [dispatch, data.targets, amounts, isValid, anyNumber]);

  const label = unitLabel(data.unit, t);

  return (
    <ChoiceOverlay
      title={t("distributeAmong.title", { total: data.total, unit: label })}
      subtitle={t(
        anyNumber ? "distributeAmong.subtitleAnyNumber" : "distributeAmong.subtitle",
        { unit: label, remaining },
      )}
      maxWidthClassName="max-w-xl"
      footer={<ConfirmButton onClick={handleConfirm} disabled={!isValid} />}
    >
      <div className="mb-4 space-y-3">
        {data.targets.map((target, i) => {
          const name = targetLabel(target, objects);
          const value = amounts[i];
          return (
            <StepperRow
              key={i}
              hoverProps={"Object" in target ? hoverProps(target.Object) : undefined}
              value={value}
              decrementLabel="−"
              incrementLabel="+"
              onDecrement={() => setAmount(i, value - 1)}
              onIncrement={() => setAmount(i, value + 1)}
              decrementDisabled={value <= 0}
              incrementDisabled={remaining <= 0}
              shortcuts={[
                {
                  key: "remaining",
                  label: t("distributeAmong.assignRemainingButton", { amount: remaining }),
                  ariaLabel: t("distributeAmong.assignRemainingTo", { count: remaining, target: name }),
                  onClick: () => setAmount(i, value + remaining),
                  disabled: remaining <= 0,
                },
                {
                  key: "clear",
                  label: t("distributeAmong.clearButton"),
                  ariaLabel: t("distributeAmong.clearTarget", { target: name }),
                  onClick: () => setAmount(i, 0),
                  disabled: value <= 0,
                },
              ]}
            >
              <span className="text-sm font-medium text-gray-200">{name}</span>
            </StepperRow>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

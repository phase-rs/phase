import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  HIDDEN_CARD_NAME,
  type AmountAssignmentControls,
  type CounterCostChoice,
  type ObjectId,
  type WaitingFor,
} from "../../adapter/types.ts";
import { dispatchInteraction } from "../../game/dispatch.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { getAmountAssignmentControls } from "../../services/engineRuntime.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { formatCounterType } from "../../viewmodel/cardProps.ts";
import { getAmountAssignmentView } from "../../viewmodel/gameStateView.ts";
import { CancelButton, ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";
import { StepperRow } from "./StepperRow.tsx";

type RemovalData = Extract<WaitingFor, { type: "RemoveCountersChoice" }>["data"];

interface RemovalRow {
  key: string;
  objectId?: ObjectId;
  name?: string;
  tapped?: boolean;
  counterType: string;
  max: number;
}

export function RemoveCountersModal({ data }: { data: RemovalData }) {
  const dispatch = useGameDispatch();
  const viewerInteraction = useGameStore((s) => s.viewerInteraction);
  const objects = useGameStore((s) => s.gameState?.objects);
  const assignment = useMemo(() => getAmountAssignmentView(viewerInteraction), [viewerInteraction]);
  const removalRows = useMemo(() => assignment?.rows.flatMap(
    ({ choiceId, max, object, counter }): RemovalRow[] => {
      if (!counter) return [];
      return [{
        key: choiceId,
        objectId: object && Number(object.reference),
        name: object?.name ?? undefined,
        tapped: object?.tapped ?? undefined,
        counterType: counter.counterType,
        max,
      }];
    },
  ), [assignment]);
  const budgets = useMemo(() => data.available.flatMap(({ object_id, counters }) => {
    const object = objects?.[object_id];
    return counters.map(([counter_type, max]) => ({
      key: JSON.stringify([object_id, counter_type]),
      objectId: object_id,
      name: object?.name === HIDDEN_CARD_NAME ? undefined : object?.name,
      tapped: object?.tapped,
      counterType: counter_type,
      max,
    }));
  }), [data.available, objects]);

  if (assignment && removalRows) {
    const { interactionId, maxTotal, declineChoice, rows } = assignment;
    return (
      <RemovalStepper
        key={interactionId}
        rows={removalRows}
        maxTotal={maxTotal}
        onRemove={(amounts) => {
          const assignments = rows.flatMap(({ choiceId }) => {
            const amount = amounts[choiceId] ?? 0;
            return amount > 0 ? [{ choiceId, amount }] : [];
          });
          return dispatchInteraction({
            interactionId,
            response: { type: "assignAmounts", data: { assignments } },
          });
        }}
        onDecline={declineChoice
          ? () => dispatchInteraction({
              interactionId,
              response: { type: "choose", data: { choiceId: declineChoice } },
            })
          : undefined}
      />
    );
  }

  return (
    <RemovalStepper
      rows={budgets}
      maxTotal={data.max_total ?? undefined}
      onDecline={data.optionality === "Optional"
        ? () => dispatch({
            type: "ChooseCountersToRemove",
            data: { response: { type: "Decline" } },
          })
        : undefined}
      onRemove={(amounts) => {
        const rows: CounterCostChoice[] = budgets.flatMap(({ key, objectId, counterType }) => {
          const count = amounts[key] ?? 0;
          return count > 0 ? [{ object_id: objectId, counter_type: counterType, count }] : [];
        });
        return dispatch({
          type: "ChooseCountersToRemove",
          data: { response: { type: "Remove", rows } },
        });
      }}
    />
  );
}

function RemovalStepper({
  rows,
  maxTotal,
  onRemove,
  onDecline,
}: {
  rows: RemovalRow[];
  maxTotal?: number;
  onRemove: (amounts: Record<string, number>) => Promise<unknown>;
  onDecline?: () => Promise<unknown>;
}) {
  const { t } = useTranslation("game");
  const hoverProps = useInspectHoverProps();
  const [amounts, setAmounts] = useState<Record<string, number>>({});
  const requestRows = useMemo(
    () => rows.map(({ key, max }): [number, number] => [max, amounts[key] ?? 0]),
    [amounts, rows],
  );
  const [projection, setProjection] = useState<{
    rows: typeof requestRows;
    maxTotal: typeof maxTotal;
    controls: AmountAssignmentControls;
  }>();
  const controls = projection?.rows === requestRows && projection.maxTotal === maxTotal
    ? projection.controls
    : undefined;

  useEffect(() => {
    let active = true;
    void getAmountAssignmentControls(requestRows, maxTotal)
      .then((controls) => {
        if (active) setProjection({ rows: requestRows, maxTotal, controls });
      })
      .catch(() => undefined);
    return () => { active = false; };
  }, [requestRows, maxTotal]);

  function changeAmount(row: RemovalRow, amount: number) {
    setAmounts({ ...amounts, [row.key]: amount });
  }

  return (
    <ChoiceOverlay
      title={t("counterRemoval.title")}
      subtitle={controls?.remaining == null ? undefined : t("counterRemoval.remaining", { remaining: controls.remaining })}
      footer={
        <div className={onDecline ? "mx-auto grid w-full max-w-lg grid-cols-2 gap-2" : undefined}>
          {onDecline && (
            <CancelButton
              label={t("counterRemoval.decline")}
              onClick={() => {
                void onDecline().catch(() => undefined);
              }}
            />
          )}
          <ConfirmButton
            label={t("counterRemoval.removeLabel")}
            disabled={!controls?.confirmable}
            onClick={() => {
              void onRemove(amounts).catch(() => undefined);
            }}
          />
        </div>
      }
    >
      <div className="mb-4 space-y-2">
        {rows.map((row, index) => {
          const amount = amounts[row.key] ?? 0;
          const rowControls = controls?.rows[index];
          return (
            <StepperRow
              key={row.key}
              hoverProps={row.objectId === undefined ? undefined : hoverProps(row.objectId)}
              value={amount}
              decrementLabel="-"
              incrementLabel="+"
              onDecrement={() => changeAmount(row, amount - 1)}
              onIncrement={() => changeAmount(row, amount + 1)}
              decrementDisabled={!rowControls?.canDecrement}
              incrementDisabled={!rowControls?.canIncrement}
            >
              <span className="text-sm font-medium text-gray-200">
                {row.name ?? (row.objectId === undefined
                  ? HIDDEN_CARD_NAME
                  : t("priorZoneChoices.object", { id: row.objectId }))}
              </span>
              {row.name === undefined && row.tapped && (
                <span className="text-xs text-gray-400">{t("card.tapped")}</span>
              )}
              <span className="text-xs text-gray-400">{formatCounterType(row.counterType)}</span>
            </StepperRow>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

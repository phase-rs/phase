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
import { useUiStore } from "../../stores/uiStore.ts";
import { formatCounterType } from "../../viewmodel/cardProps.ts";
import { getAmountAssignmentView } from "../../viewmodel/gameStateView.ts";
import { CancelButton, ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";
import { StepperRow } from "./StepperRow.tsx";

type RemovalData = Extract<WaitingFor, { type: "RemoveCountersChoice" }>["data"];

function highlightRemovalObject(objectId: ObjectId | null) {
  useUiStore.setState({ hoveredRemovalObjectId: objectId });
}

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
      const objectId = object && Number(object.reference);
      return [{
        key: choiceId,
        objectId,
        name: objectId !== undefined && objects?.[objectId]?.face_down ? undefined : object?.name ?? undefined,
        tapped: object?.tapped ?? undefined,
        counterType: counter.counterType,
        max,
      }];
    },
  ), [assignment, objects]);
  const budgets = useMemo(() => data.available.flatMap(({ object_id, counters }) => {
    const object = objects?.[object_id];
    return counters.map(([counter_type, max]) => ({
      key: JSON.stringify([object_id, counter_type]),
      objectId: object_id,
      name: object?.face_down || object?.name === HIDDEN_CARD_NAME ? undefined : object?.name,
      tapped: object?.tapped,
      counterType: counter_type,
      max,
    }));
  }), [data.available, objects]);

  if (assignment && removalRows) {
    const { interactionId, minTotal, maxTotal, declineChoice, rows } = assignment;
    return (
      <RemovalStepper
        key={interactionId}
        rows={removalRows}
        minTotal={minTotal}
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
      minTotal={data.min_total ?? 0}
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
  minTotal,
  maxTotal,
  onRemove,
  onDecline,
}: {
  rows: RemovalRow[];
  /** The engine-published fewest counters the answer may remove. */
  minTotal: number;
  maxTotal?: number;
  onRemove: (amounts: Record<string, number>) => Promise<unknown>;
  onDecline?: () => Promise<unknown>;
}) {
  const { t } = useTranslation(["game", "multiplayer"]);
  const hoverProps = useInspectHoverProps(highlightRemovalObject);
  const [amounts, setAmounts] = useState<Record<string, number>>({});
  const requestRows = useMemo(
    () => rows.map(({ key, max }): [number, number] => [max, amounts[key] ?? 0]),
    [amounts, rows],
  );
  const [attempt, setAttempt] = useState(0);
  const [projection, setProjection] = useState<{
    rows: typeof requestRows;
    minTotal: typeof minTotal;
    maxTotal: typeof maxTotal;
    controls: AmountAssignmentControls | null;
  }>();
  const controls = projection?.rows === requestRows
    && projection.minTotal === minTotal
    && projection.maxTotal === maxTotal
    ? projection.controls
    : undefined;

  useEffect(() => {
    const candidateIds = new Set<ObjectId>();
    for (const { objectId } of rows) {
      if (objectId !== undefined) candidateIds.add(objectId);
    }
    useUiStore.setState({ removalCandidateIds: candidateIds });
    return () => useUiStore.setState({ removalCandidateIds: null });
  }, [rows]);

  useEffect(() => () => useUiStore.setState({
    focusedRemovalObjectId: null,
    hoveredRemovalObjectId: null,
  }), []);

  useEffect(() => {
    let active = true;
    void getAmountAssignmentControls(requestRows, maxTotal, minTotal)
      .then((controls) => {
        if (active) setProjection({ rows: requestRows, minTotal, maxTotal, controls });
      })
      .catch(() => {
        if (active) setProjection({ rows: requestRows, minTotal, maxTotal, controls: null });
      });
    return () => { active = false; };
  }, [requestRows, minTotal, maxTotal, attempt]);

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
            label={controls === null ? t("multiplayer:connectionToast.retry") : t("counterRemoval.removeLabel")}
            disabled={controls !== null && !controls?.confirmable}
            onClick={() => {
              if (controls === null) {
                setProjection(undefined);
                setAttempt((previous) => previous + 1);
              } else {
                void onRemove(amounts).catch(() => undefined);
              }
            }}
          />
        </div>
      }
    >
      <div className="mb-4 space-y-2">
        {rows.map((row, index) => {
          const amount = amounts[row.key] ?? 0;
          const rowControls = controls?.rows[index];
          const { objectId } = row;
          const reference = objectId === undefined ? undefined : t("priorZoneChoices.object", { id: objectId });
          const name = row.name ?? reference ?? HIDDEN_CARD_NAME;
          const counter = formatCounterType(row.counterType);
          const inspectProps = objectId === undefined ? undefined : hoverProps(objectId);
          const rowLabel = row.name && reference ? `${name} (${reference}) ${counter}` : `${name} ${counter}`;
          return (
            <StepperRow
              key={row.key}
              disabledMode="aria"
              hoverProps={inspectProps && objectId !== undefined ? {
                ...inspectProps,
                onPointerEnter: (event) => {
                  if (event.pointerType !== "touch") {
                    highlightRemovalObject(objectId);
                  }
                  inspectProps.onPointerEnter(event);
                },
                onPointerLeave: (event) => {
                  // Releasing a touch also sends a leave, so keep the long-press highlight visible.
                  if (event.pointerType !== "touch") highlightRemovalObject(null);
                  inspectProps.onPointerLeave(event);
                },
              } : undefined}
              focusProps={objectId === undefined ? undefined : {
                tabIndex: 0,
                onFocus: (event) => {
                  if (event.target.matches(":focus-visible")) {
                    useUiStore.setState({
                      focusedRemovalObjectId: objectId,
                      hoveredRemovalObjectId: null,
                    });
                  }
                },
                onBlur: (event) => {
                  if (!event.currentTarget.contains(event.relatedTarget)) {
                    useUiStore.setState({ focusedRemovalObjectId: null });
                  }
                },
              }}
              value={amount}
              decrementLabel="-"
              incrementLabel="+"
              decrementAriaLabel={`- ${rowLabel}`}
              incrementAriaLabel={`+ ${rowLabel}`}
              onDecrement={() => changeAmount(row, amount - 1)}
              onIncrement={() => changeAmount(row, amount + 1)}
              decrementDisabled={!rowControls?.canDecrement}
              incrementDisabled={!rowControls?.canIncrement}
            >
              <span className="text-sm font-medium text-gray-200">
                {name}
              </span>
              {row.name === undefined && row.tapped && (
                <span className="text-xs text-gray-400">{t("card.tapped")}</span>
              )}
              <span className="text-xs text-gray-400">{counter}</span>
            </StepperRow>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

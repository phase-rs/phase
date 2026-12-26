import { useCallback, useEffect } from "react";
import { useTranslation } from "react-i18next";

import type { PendingTriggerSummary } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { useLocalizedCardContent } from "../../hooks/useLocalizedCardContent.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { renderDescription } from "../../utils/description.ts";
import { CardTextReference } from "../card/CardTextReference.tsx";
import { RichLabel } from "../mana/RichLabel.tsx";
import { DialogShell } from "./DialogShell.tsx";
import { ReorderRow, ReorderRowList } from "./reorder/ReorderRowList";
import { useReorderList } from "./reorder/useReorderList";

const EMPTY_TRIGGER_SUMMARIES: PendingTriggerSummary[] = [];

/**
 * CR 603.3b: Surfaced when the local player must choose the order in which
 * their simultaneously-triggered abilities are placed on the stack. The engine
 * owns ALL ordering logic — this component only permutes an index array (the
 * `triggers` payload the engine provided) and dispatches the chosen
 * permutation via `GameAction::OrderTriggers`. No rules computation; no
 * re-derivation from `state.objects`. Labels at the list ends are pure
 * display formatting of CR 405.3 (LIFO).
 */
export function TriggerOrderModal() {
  const { t } = useTranslation("game");
  const waitingFor = useGameStore((s) => s.waitingFor);
  const dispatch = useGameDispatch();
  const hoverProps = useInspectHoverProps();

  const isOrderTriggers = waitingFor?.type === "OrderTriggers";
  const engineTriggers = isOrderTriggers
    ? waitingFor.data.triggers
    : EMPTY_TRIGGER_SUMMARIES;

  // Local UI state: the chosen permutation (indices into engineTriggers).
  // Starts as identity. Reset whenever the engine sends a new prompt because
  // successive CR 603.3b groups can have the same trigger count.
  const { order, setOrder, move } = useReorderList(() => engineTriggers.map((_, i) => i));
  useEffect(() => {
    setOrder(engineTriggers.map((_, i) => i));
  }, [engineTriggers, isOrderTriggers, setOrder]);

  const handleConfirm = useCallback(() => {
    dispatch({ type: "OrderTriggers", data: { order } });
  }, [dispatch, order]);

  if (!isOrderTriggers || engineTriggers.length === 0 || order.length !== engineTriggers.length) return null;

  return (
    <DialogShell
      eyebrow={t("triggerOrder.eyebrow")}
      title={t("triggerOrder.title")}
      subtitle={t("triggerOrder.subtitle")}
      size="md"
      footer={
        <button
          type="button"
          onClick={handleConfirm}
          className="min-h-11 rounded-[16px] bg-cyan-500/80 px-5 py-3 font-semibold text-white transition hover:bg-cyan-500"
        >
          {t("triggerOrder.confirmOrder")}
        </button>
      }
    >
      <div className="px-3 py-3 lg:px-5 lg:py-5">
        <div className="mb-2 text-xs uppercase tracking-wide text-white/50">
          {t("triggerOrder.resolvesLast")}
        </div>
        <ReorderRowList order={order} onReorder={setOrder}>
          {order.map((engineIndex, position) => (
            <TriggerOrderRow
              key={engineIndex}
              engineIndex={engineIndex}
              trigger={engineTriggers[engineIndex]}
              position={position}
              total={order.length}
              onMove={move}
              hoverProps={hoverProps(engineTriggers[engineIndex].source_id)}
            />
          ))}
        </ReorderRowList>
        <div className="mt-2 text-xs uppercase tracking-wide text-white/50">
          {t("triggerOrder.resolvesFirst")}
        </div>
      </div>
    </DialogShell>
  );
}

function TriggerOrderRow({
  trigger,
  engineIndex,
  position,
  total,
  onMove,
  hoverProps,
}: {
  trigger: PendingTriggerSummary;
  engineIndex: number;
  position: number;
  total: number;
  onMove: (from: number, to: number) => void;
  hoverProps: ReturnType<ReturnType<typeof useInspectHoverProps>>;
}) {
  const { t } = useTranslation("game");
  const localized = useLocalizedCardContent(trigger.source_name);
  const name = localized?.name || trigger.source_name
    || t("triggerOrder.triggerFallback", { number: engineIndex + 1 });
  return (
    <ReorderRow
      value={engineIndex}
      label={name}
      position={position}
      total={total}
      onMove={onMove}
      hoverProps={hoverProps}
    >
      <div className="min-w-0 flex-1 text-left">
        <div className="font-semibold text-white">{name}</div>
        {trigger.description && (
          <div className="mt-1 text-sm text-white/70">
            {localized?.oracle_text && <div className="mb-1 text-xs text-slate-400">{t("cardTextReference.originalAbility")}</div>}
            <RichLabel text={renderDescription(trigger.description, trigger.source_name)} size="xs" />
          </div>
        )}
        <CardTextReference text={localized?.oracle_text} />
      </div>
    </ReorderRow>
  );
}

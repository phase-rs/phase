import { useTranslation } from "react-i18next";

import { menuButtonClass } from "../../menu/buttonStyles";
import { PopoverMenu, popoverMenuItemClass } from "../../menu/PopoverMenu";
import { MenuSelect } from "../../ui/MenuSelect";
import {
  resolveBoardOrdering,
  type DraftBoardOrder,
  type DraftBoardOrdering,
  type DraftBoardSort,
} from "./workspacePreferences";

interface PoolOrderingControlsProps {
  value: DraftBoardOrdering;
  hasRarity: boolean;
  disabled?: boolean;
  presentation?: "select" | "popover" | "buttons";
  onChange(next: DraftBoardOrdering): void;
}

export function PoolOrderingControls({
  value,
  hasRarity,
  disabled,
  presentation = "select",
  onChange,
}: PoolOrderingControlsProps) {
  const { t } = useTranslation("draft");
  const { sort, order } = resolveBoardOrdering(value, hasRarity);
  const groups: DraftBoardSort[] = hasRarity ? ["cmc", "color", "rarity", "type"] : ["cmc", "color", "type"];
  const orders: DraftBoardOrder[] = [...groups, "name", "none"];
  const groupLabel = t("workspace.sort.label");
  const orderLabel = t("workspace.sort.thenOrderBy");
  const swapLabel = t("workspace.sort.swap");
  const canGroup = (key: DraftBoardOrder): key is DraftBoardSort =>
    key !== "name" && key !== "none";
  const changeGroup = (next: DraftBoardSort) => onChange({ sort: next, order: next === order ? sort : order });
  const orderAllowed = (key: DraftBoardOrder) => key !== sort || canGroup(order);
  const changeOrder = (next: DraftBoardOrder) => {
    if (!orderAllowed(next)) return;
    onChange({ sort: next === sort && canGroup(order) ? order : sort, order: next });
  };
  const swap = (close?: () => void) => (
    <button
      type="button"
      aria-label={swapLabel}
      title={swapLabel}
      disabled={disabled || !canGroup(order)}
      onClick={() => {
        if (!canGroup(order)) return;
        onChange({ sort: order, order: sort });
        close?.();
      }}
      className={menuButtonClass({ tone: "neutral", size: "xs", disabled: disabled || !canGroup(order), className: "max-[1200px]:min-h-11 max-[1200px]:min-w-11" })}
    >
      <span aria-hidden="true">⇄</span>
    </button>
  );
  const buttons = (close?: () => void) => (
    <div className="grid gap-2">
      {([
        [groupLabel, groups, sort, (key: DraftBoardOrder) => { if (canGroup(key)) changeGroup(key); }, () => true],
        [orderLabel, orders, order, changeOrder, orderAllowed],
      ] as const).map(([label, keys, current, select, allowed]) => (
        <div key={label} role="group" aria-label={label} className="grid grid-cols-2 gap-1">
          <span className="col-span-2 text-sm text-fg-muted">{label}</span>
          {keys.map((key) => (
            <button
              key={key}
              type="button"
              disabled={disabled || !allowed(key)}
              aria-pressed={current === key}
              className={`${popoverMenuItemClass} disabled:cursor-not-allowed disabled:opacity-40 max-[1200px]:min-h-11 max-[1200px]:min-w-11 ${current === key ? "bg-jade/15 text-jade-text" : ""}`}
              onClick={() => { select(key); close?.(); }}
            >
              {t(`workspace.sort.${key}`)}
            </button>
          ))}
        </div>
      ))}
      {swap(close)}
    </div>
  );
  if (presentation === "buttons") return buttons();
  if (presentation === "popover") {
    return (
      <PopoverMenu
        ariaLabel={groupLabel}
        variant="dialog"
        menuWidthPx={240}
        renderTrigger={({ ref, open, toggle }) => (
          <button
            ref={ref}
            type="button"
            aria-expanded={open}
            aria-haspopup="dialog"
            disabled={disabled}
            onClick={toggle}
            className={menuButtonClass({ tone: "neutral", size: "xs", disabled, className: "min-h-11 min-w-11 shrink-0" })}
          >
            {groupLabel}
          </button>
        )}
      >
        {(close, focusTrigger) => buttons(() => { focusTrigger(); close(); })}
      </PopoverMenu>
    );
  }

  return (
    <>
      <div className="flex items-center gap-2 text-sm text-fg-muted">
        <span>{groupLabel}</span>
        <MenuSelect
          ariaLabel={groupLabel}
          label={t(`workspace.sort.${sort}`)}
          selectedValue={sort}
          items={groups.map((key) => ({ value: key, label: t(`workspace.sort.${key}`) }))}
          menuLayout="dropdown"
          restoreFocusOnSelect
          className="min-h-9 max-[1200px]:min-h-11 max-[1200px]:min-w-11"
          disabled={disabled}
          onSelect={(key) => changeGroup(key as DraftBoardSort)}
        />
      </div>
      {swap()}
      <div className="flex items-center gap-2 text-sm text-fg-muted">
        <span>{orderLabel}</span>
        <MenuSelect
          ariaLabel={orderLabel}
          label={t(`workspace.sort.${order}`)}
          selectedValue={order}
          items={orders.map((key) => ({
            value: key, label: t(`workspace.sort.${key}`), disabled: !orderAllowed(key),
          }))}
          menuLayout="dropdown"
          restoreFocusOnSelect
          className="min-h-9 max-[1200px]:min-h-11 max-[1200px]:min-w-11"
          disabled={disabled}
          onSelect={(key) => changeOrder(key as DraftBoardOrder)}
        />
      </div>
    </>
  );
}

import type { ParseKeys, TFunction } from "i18next";
import { useCallback, useState } from "react";

import type { GameObject, ObjectId, WaitingFor } from "../../../adapter/types";
import { CancelButton } from "../ChoiceOverlay";

export const CHOICE_CARD_IMAGE_CLASS = "";

function canReorder(
  from: number,
  to: number,
  length: number,
  allowMove?: (from: number, to: number) => boolean,
) {
  return Number.isInteger(from) && Number.isInteger(to) &&
    from >= 0 && from < length && to >= 0 && to < length &&
    (!allowMove || allowMove(from, to));
}

export function useReorderCards(
  cards: ObjectId[],
  allowMove?: (from: number, to: number) => boolean,
) {
  const [order, setOrder] = useState(cards);
  const canMove = useCallback(
    (from: number, to: number) => canReorder(from, to, order.length, allowMove),
    [order.length, allowMove],
  );
  const move = useCallback((from: number, to: number) => {
    setOrder((current) => {
      if (from === to || !canReorder(from, to, current.length, allowMove)) return current;
      const next = [...current];
      const [card] = next.splice(from, 1);
      next.splice(to, 0, card);
      return next;
    });
  }, [allowMove]);
  return { order, setOrder, canMove, move };
}

type SearchChoice = Extract<WaitingFor, { type: "SearchChoice" }>;

export function CostActionFooter({
  onCancel,
  children,
}: {
  onCancel: () => void;
  children: React.ReactNode;
}) {
  return (
    <div className="mx-auto flex w-full max-w-xl flex-col gap-2 sm:flex-row">
      <div className="flex-1">
        <CancelButton onClick={onCancel} />
      </div>
      <div className="flex-1">{children}</div>
    </div>
  );
}

export function canAssignDistinctCardTypes(
  objects: Record<ObjectId, GameObject | undefined>,
  selectedIds: ObjectId[],
  categories: string[],
): boolean {
  if (selectedIds.length === 0) return true;
  if (selectedIds.length > categories.length) return false;

  const cardOptions = selectedIds
    .map((id) => {
      const obj = objects[id];
      if (!obj) return null;
      return categories
        .map((category, index) =>
          obj.card_types.core_types.includes(category) ? index : -1,
        )
        .filter((index) => index >= 0);
    });

  if (cardOptions.some((options) => !options || options.length === 0)) {
    return false;
  }

  const sortedOptions = [...cardOptions]
    .filter((options): options is number[] => Array.isArray(options))
    .sort((a, b) => a.length - b.length);
  const used = new Array(categories.length).fill(false);

  const assign = (idx: number): boolean => {
    if (idx === sortedOptions.length) return true;
    for (const categoryIndex of sortedOptions[idx]) {
      if (used[categoryIndex]) continue;
      used[categoryIndex] = true;
      if (assign(idx + 1)) return true;
      used[categoryIndex] = false;
    }
    return false;
  };

  return assign(0);
}

export function searchChoiceSubtitle(data: SearchChoice["data"], t: TFunction<"game">): string {
  const constraint = data.constraint;
  const allowsPartialFind = searchChoiceAllowsPartialFind(data);
  const opts = { count: data.count };

  if (constraint?.type === "MatchEachFilter") {
    return allowsPartialFind
      ? t("cardChoice.search.subtitleMatchUpTo", opts)
      : t("cardChoice.search.subtitleMatchExact", opts);
  }
  if (constraint?.type === "SharesQualities") {
    switch (constraint.relation) {
      case "DoesNotShare":
        return allowsPartialFind
          ? t("cardChoice.search.subtitleDistinctUpTo", opts)
          : t("cardChoice.search.subtitleDistinctExact", opts);
      case "Shares":
        return allowsPartialFind
          ? t("cardChoice.search.subtitleUpTo", opts)
          : t("cardChoice.search.subtitleExact", opts);
      default: {
        const _exhaustive: never = constraint.relation;
        return _exhaustive;
      }
    }
  }
  if (constraint?.type === "TotalManaValue") {
    return allowsPartialFind
      ? t("cardChoice.search.subtitleManaValueUpTo", opts)
      : t("cardChoice.search.subtitleManaValueExact", opts);
  }

  return data.up_to
    ? t("cardChoice.search.subtitleUpTo", opts)
    : t("cardChoice.search.subtitleExact", opts);
}

export function searchChoiceAllowsPartialFind(data: SearchChoice["data"]): boolean {
  return (
    data.up_to === true ||
    data.allows_partial_find === true ||
    (data.constraint != null && data.constraint.type !== "None")
  );
}

export type EffectZoneMode =
  | "Sacrifice"
  | "Topdeck"
  | "Bottomdeck"
  | "Hand"
  | "Exile"
  | "Battlefield"
  | "Untap"
  | "Tap"
  | "Attach"
  | "Cast";

export const EFFECT_ZONE_VISUAL_CLASSES: Record<
  EffectZoneMode,
  { ring: string; overlay: string; badge: string }
> = {
  Sacrifice: {
    ring: "ring-red-400/80",
    overlay: "bg-red-500/20",
    badge: "bg-red-500/90",
  },
  Topdeck: {
    ring: "ring-sky-300/80",
    overlay: "bg-sky-500/20",
    badge: "bg-sky-500/90",
  },
  Bottomdeck: {
    ring: "ring-sky-300/80",
    overlay: "bg-sky-500/20",
    badge: "bg-sky-500/90",
  },
  Hand: {
    ring: "ring-sky-300/80",
    overlay: "bg-sky-500/20",
    badge: "bg-sky-500/90",
  },
  Exile: {
    ring: "ring-violet-300/80",
    overlay: "bg-violet-500/20",
    badge: "bg-violet-500/90",
  },
  Battlefield: {
    ring: "ring-emerald-400/80",
    overlay: "bg-emerald-500/20",
    badge: "bg-emerald-500/90",
  },
  Untap: {
    ring: "ring-cyan-400/80",
    overlay: "bg-cyan-500/20",
    badge: "bg-cyan-500/90",
  },
  Tap: {
    ring: "ring-amber-400/80",
    overlay: "bg-amber-500/20",
    badge: "bg-amber-500/90",
  },
  Attach: {
    ring: "ring-violet-300/80",
    overlay: "bg-violet-500/20",
    badge: "bg-violet-500/90",
  },
  Cast: {
    ring: "ring-sky-300/80",
    overlay: "bg-sky-500/20",
    badge: "bg-sky-500/90",
  },
};

export const EFFECT_ZONE_ACTION_LABEL_KEYS = {
  Sacrifice: "cardChoice.effectZone.labelConfirm",
  Topdeck: "cardChoice.effectZone.labelTop",
  Bottomdeck: "cardChoice.effectZone.labelBottom",
  Hand: "cardChoice.effectZone.labelReturn",
  Exile: "cardChoice.effectZone.labelExile",
  Battlefield: "cardChoice.effectZone.labelPut",
  Untap: "cardChoice.effectZone.labelConfirm",
  Tap: "cardChoice.effectZone.labelConfirm",
  Attach: "cardChoice.effectZone.labelAttach",
  Cast: "cardChoice.effectZone.labelCast",
} as const satisfies Record<EffectZoneMode, ParseKeys<"game">>;

export const EFFECT_ZONE_BADGE_KEYS = {
  Sacrifice: "cardChoice.badges.sacrifice",
  Topdeck: "cardChoice.badges.put",
  Bottomdeck: "cardChoice.badges.put",
  Hand: "cardChoice.badges.return",
  Exile: "cardChoice.badges.exile",
  Battlefield: "cardChoice.badges.put",
  Untap: "cardChoice.badges.untap",
  Tap: "cardChoice.badges.tap",
  Attach: "cardChoice.badges.attach",
  Cast: "cardChoice.badges.cast",
} as const satisfies Record<EffectZoneMode, ParseKeys<"game">>;

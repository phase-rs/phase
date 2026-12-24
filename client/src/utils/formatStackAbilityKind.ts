import type { TFunction } from "i18next";

import type { StackAbilityKindView } from "../adapter/types.ts";

export function formatStackAbilityKind(kind: StackAbilityKindView, t: TFunction<"game">): string {
  switch (kind.type) {
    case "Activated":
      return kind.data.number != null
        ? t("stack.activatedAbilityNumber", { number: kind.data.number })
        : t("stack.activatedAbility");
    case "Triggered":
      return t("stack.triggeredAbility");
  }
}

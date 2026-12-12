import type { CastPaymentMode, GameAction } from "../adapter/types";
import { usePreferencesStore } from "../stores/preferencesStore";
import { useUiStore } from "../stores/uiStore";

const MANUAL_CAST_PAYMENT_MODE: CastPaymentMode = { type: "Manual" };
const AUTO_EXCEPT_SACRIFICIAL_MANA_PAYMENT_MODE: CastPaymentMode = {
  type: "AutoExceptSacrificialMana",
};

export function applySpellPaymentPreference(action: GameAction): GameAction {
  // Manual is the per-game escape hatch and deliberately dominates the saved
  // preference. Otherwise stamp every cast-family action, and every ability
  // activation, land mana taps included, with the exact engine mode so all
  // casting and activation routes share the same payment semantics. The engine
  // decides whether the activated ability pays mana at all (a cost with no mana
  // in it, such as Sol Ring's or a basic land's {T}, has no window), so the mode
  // is forwarded unconditionally.
  const preference = usePreferencesStore.getState().spellPaymentMode;
  const mode = useUiStore.getState().manualManaOverride || preference === "manual"
    ? MANUAL_CAST_PAYMENT_MODE
    : preference === "autoExceptSacrificialMana"
      ? AUTO_EXCEPT_SACRIFICIAL_MANA_PAYMENT_MODE
      : null;
  if (!mode) return action;

  switch (action.type) {
    case "CastSpell":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "CastSpellForFree":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "CastSpellAsMiracle":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "CastSpellAsMadness":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "CastSpellAsSneak":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "CastSpellAsWebSlinging":
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "ActivateAbility":
      // The engine offers an activation only a manual payment can complete as
      // Manual already; Manual dominates, so a saved automatic preference
      // never replaces it.
      if (action.data.payment_mode?.type === "Manual") return action;
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    case "TapLandForMana":
      // A land's mana ability is an activation too: one whose cost holds only
      // generic mana (Overflowing Basin's {1}) opens its own payment window in
      // Manual. The engine pays any other land cost automatically (a filter
      // land's hybrid, a coloured cost), so stamping Manual on every land tap
      // stays correct. As for ActivateAbility, Manual dominates and is never
      // replaced.
      if (action.data.payment_mode?.type === "Manual") return action;
      return {
        ...action,
        data: { ...action.data, payment_mode: mode },
      };
    default:
      return action;
  }
}

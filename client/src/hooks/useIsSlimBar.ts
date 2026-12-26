import { useIsPhoneScreen } from "./useIsPhoneScreen.ts";
import { useMediaQuery } from "./useMediaQuery.ts";

/** The docked one-row bar: every screen from 1024px wide up that is not a phone. Narrower
 *  screens keep main's stacked HUD, its phase chip and its Undo placement, which the row's
 *  Undo dock (written for the wide desktop) does not suit. */
export function useIsSlimBar(): boolean {
  const phone = useIsPhoneScreen();
  const wide = useMediaQuery("(min-width: 1024px)");
  return !phone && wide;
}

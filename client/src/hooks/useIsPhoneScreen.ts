import { useIsCompactHeight } from "./useIsCompactHeight.ts";
import { useIsMobile } from "./useIsMobile.ts";

/** Narrower than the smallest tablet held upright (744px), with room to spare. */
const PHONE_WIDTH = 600;

/** True on a phone, either way up: too narrow, or too short, to lay a board out as a tablet or desktop does. */
export function useIsPhoneScreen(): boolean {
  const narrow = useIsMobile(PHONE_WIDTH);
  const short = useIsCompactHeight();
  return narrow || short;
}

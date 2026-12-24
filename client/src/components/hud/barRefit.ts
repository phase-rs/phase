/** The docked bar learns its room from a slot whose padding is the reserves beside it (the action rail, the piles, the docked log).
 *  Whoever changes one of those reserves says so here, once the new value is written: the bar then refits in that same task,
 *  before the frame is painted and outside any ResizeObserver delivery (a refit that resizes the bar inside one trips the
 *  browser's "ResizeObserver loop completed with undelivered notifications"). The bar's own observer stays for sizes nothing
 *  announces (fonts, zoom). */
export const BAR_REFIT_EVENT = "phase:bar-refit";

export function requestBarRefit(): void {
  window.dispatchEvent(new Event(BAR_REFIT_EVENT));
}

/**
 * Geometry of the right-hand peek tab ("Move dialog out of the way") and its
 * restore tab ("Restore dialog"): one place for the invisible touch area, for
 * how far the open tab hangs past its dialog and for where the restore tab
 * sits on a short screen.
 *
 * Both tabs are drawn 36px wide and stay that way. On a coarse pointer an
 * invisible `::before` box widens what a touch reaches to 44px, the width of a
 * tap target; a mouse gets exactly the drawn box. DialogShell owns the phone's
 * square Open target and its clearance from Close. The square Restore tab uses
 * the stacked log's view row when it fits, growing 4px on every side. The
 * added area is small and sits where it takes least:
 *   - the open tab grows 4px to each side. Its inner 4px lie over the dialog, just inside the 24-32px of it
 * the drawn tab already covers (the placement below sets how far it hangs); its
 *     outer 4px lie in the gutter beside the dialog. A full-bleed `choice` card
 *     leaves no such gutter, so that placement grows 8px inward instead, and
 *     `ChoiceOverlay` reserves room for it;
 *   - the restore tab grows 8px toward the board, never toward the screen edge:
 *     on the right a dialog that fills the width leaves its first card tile
 *     peeking out beside the tab, and a tap on that tile must stay a tap on the
 *     tile. A permanent drawn in the board's outer column at the tab's height can
 *     sit under this strip; that is the trade for a 44px target and is listed in
 *     the pull request.
 *
 * The open tab hangs past the dialog's right edge so it reads as attached to it.
 * That overhang must fit in the screen gutter beside the dialog, or the screen
 * edge clips the drawn tab. On a coarse pointer the 4px its hit area adds must
 * fit too, since a clipped band is lost reach. From `lg` up the `dialog` and
 * `choice` surfaces leave room, so the tab hangs a fixed 12px there. Below it a `dialog` or
 * `choice` card can leave as little as its own 4px or 8px gutter, and the
 * picker's `tight` card 12px at its narrowest, so those placements compute
 * `right` from the card's distance to the screen edge. A mouse has no band to
 * fit, so it keeps the same 12px until the drawn box itself would clip and then
 * moves inward only that far: a `dialog` card that fills its 8px gutter on a
 * 744px screen hangs all 8px, its edge flush with the screen. Only a coarse
 * pointer also pays for its 4px outer band, so only `pointer-coarse:` adds it,
 * and the same calculation then moves 4px further in. `choice` pays for nothing
 * below `lg`, because its band grows inward, never toward the edge. The gutter
 * differs by surface, so each surface names its own placement. Class names are
 * written out whole so Tailwind can find them.
 *
 * Tailwind (v4 `compile.ts`) sorts a candidate by a bitmask with one bit per
 * variant, compared numerically, so stacking variants always outranks every
 * subset of them. That is why the coarse `right` also carries a stacked
 * `lg:pointer-coarse:right-0`: `lg:right-0` alone cannot be relied on to outrank
 * `pointer-coarse:right-[...]` (which of the two holds the higher bit follows
 * the variant order), while the stacked form holds both bits and sorts last
 * whatever that order is. Below `lg` the only remaining pair is a base utility
 * against one variant, and the base utility always holds the empty mask.
 */

/** `border-box + 1px`: the pseudo-element is positioned from the padding box, so
 * each side adds the 1px border to the extension it means. */
const HIT_BOTH_SIDES =
  "pointer-coarse:before:absolute pointer-coarse:before:inset-y-0 pointer-coarse:before:-left-[5px] pointer-coarse:before:-right-[5px] pointer-coarse:before:content-['']";
/** Keep a sliver of the dialog unless it would cover log controls. */
export function peekSlide(narrow: boolean, logOpen: boolean) {
  return narrow
    ? { x: 0, y: logOpen ? "100vh" : "calc(100vh - 64px)" }
    : { x: logOpen ? "100vw" : "calc(100vw - 32px)", y: 0 };
}

/** Extend 4px past the border, or farther to keep a 44px target at small roots. */
export const PEEK_SQUARE_TOUCH_AREA =
  "pointer-coarse:before:absolute pointer-coarse:before:inset-[min(-5px,calc((100%_-_44px)/2))] pointer-coarse:before:content-['']";
/** Below `lg` the open game log takes the bottom half of the screen, and on a narrow one the board above
 * it has no free spot: cards and chips fill it and the player strip crosses its top. There the square
 * tab stands on the log itself, at the right end of its view row, past the view buttons. PeekRestoreTab
 * measures the slot against the view buttons and the log's safe bottom edge.
 * Keep the square and its slot on the same 4px spacing scale as the fixed-size labels. */
export const PEEK_SQUARE_LOG_OPEN = [
  "max-lg:[body:has([data-log-open])_&]:[--spacing:4px]",
  "max-lg:[body:has([data-log-open])_&]:left-auto!",
  "max-lg:[body:has([data-log-open])_&]:right-[calc(12px_+_env(safe-area-inset-right,0px))]",
].join(" ");
/** Reserve 12px inset + 36px square + 4px touch extension + 4px gap. Scaling the gaps and
 * padding with the root font squeezed out the 10px labels. Let translated labels wrap
 * inside their buttons rather than pushing the count into the Restore slot. */
export const PEEK_LOG_ROW_SLOT = [
  "max-lg:[body:has([data-peek-tab=square])_&]:[&_button]:min-w-11",
  "max-lg:[body:has([data-peek-tab=square])_&]:[&_button]:px-[clamp(2px,8px_-_env(safe-area-inset-right,0px),8px)]",
  "max-lg:[body:has([data-peek-tab=square])_&]:[&_button]:[overflow-wrap:anywhere]",
  "max-lg:[body:has([data-peek-tab=square])_&]:[&>span]:shrink-[99]",
  "max-lg:[body:has([data-peek-tab=square])_&]:pr-[calc(56px_+_env(safe-area-inset-right,0px))]",
].join(" ");
const HIT_INWARD =
  "pointer-coarse:before:absolute pointer-coarse:before:inset-y-0 pointer-coarse:before:-left-[9px] pointer-coarse:before:-right-px pointer-coarse:before:content-['']";

/** Where the open tab sits against its dialog, by the gutter beside the dialog:
 *  - `centred`: the dialog leaves room at its side (a small centred panel); the
 *    tab hangs 12px, a third of its width.
 *  - `dialog`: `DialogShell`'s overlay leaves `the safe-area inset plus 0.5rem` on each
 *    side below `lg` and the inset plus 1rem from `lg`, and the card is centred in what is
 *    left. Below `lg` the tab's `right` is the larger of -12px and the negative
 *    of the card's right gutter, so it hangs 12px where that gutter holds the
 *    hang and the whole gutter where it does not. The coarse form's `+ 4px`
 *    shortens the hang by 4px so the outer touch band stays on screen: a
 *    centred panel keeps the 12px hang, a mouse's tab on a card that fills the
 *    overlay's 8px gutter hangs all 8px and is flush, a coarse pointer's hangs
 *    4px.
 *  - `choice`: a `ChoiceOverlay` card may reach the screen edge below `lg`
 *    (`w-full`, or a `w-fit` card whose options fill the width), so the tab's
 *    `right` there is the larger of -12px and the negative of the card's
 *    distance to the right safe-area edge: a 12px hang where a narrower card
 *    leaves a gutter, flush with that edge where the card fills the screen, so
 *    a phone's cutout never covers the tab. Its hit area grows inward
 *    only, into the strip `ChoiceOverlay` reserves for it. From `lg` the overlay
 *    leaves 16px.
 *  - `tight`: the attack picker's card is `max-w-[420px]` (Attack All) or
 *    `max-w-[760px]` (Distribute), centred in an overlay on the board column
 *    that paints nothing past its own edge. The overlay is a size container
 *    padded by `the safe-area inset plus 0.75rem`, so the gutter to its right edge
 *    is that padding plus `(100cqw - card) / 2`: wide on a tablet, 12px where
 *    the card fills the padded width. `100cqw`, unlike `100vw`, follows the
 *    column beside a docked game log and the column's zoom. Its `right` is the
 *    negative of that gutter (down to -12px), plus the coarse pointer's 4px.
 *
 * `right-0` lives in these strings rather than beside them in `PeekTab`: below
 * `lg` the edge-aware placements set `right` themselves, and two `right-*`
 * utilities of equal specificity would fight over which wins. */
export type PeekTabPlacement = "centred" | "mulligan" | "dialog" | "choice" | "tight";

// A side tab reaches 4px inward. Mirror the dialog placement below: a full
// 12px overhang needs 2.25rem - 8px. In a smaller gutter reserve the extra
// intrusion as well. Columns retain at least the full tab width by setting
// --peek-min-extra to zero. Padding percentages use the inner width (two borders
// less than the wrapper used by the tab).
export const PEEK_OPTION_CLEARANCE =
  "[@media(min-width:640px)]:pointer-coarse:pr-[calc(max(2.25rem,36px)_+_max(var(--peek-min-extra,-8px),calc((100%_+_2px_+_env(safe-area-inset-left,0px)_+_env(safe-area-inset-right,0px)_-_100vw)/2_+_8px)))]";

export const PEEK_TAB_PLACEMENT: Record<PeekTabPlacement, string> = {
  centred: `right-0 translate-x-1/3 ${HIT_BOTH_SIDES}`,
  // Only hang into the padding inside the scrollport. A classic scrollbar
  // consumes viewport width outside it. Leave 4px for the touch extension.
  mulligan: `right-0 translate-x-[min(12px,0.5rem)] pointer-coarse:translate-x-[min(12px,calc(0.5rem_-_4px))] lg:translate-x-[12px] lg:pointer-coarse:translate-x-[12px] ${HIT_BOTH_SIDES}`,
  // `100%` is the card's width and `100vw` the screen, so the calc is exactly
  // the negative of the gutter inside the safe right edge. Both insets
  // reduce the usable width. Only the coarse form's `+ 4px` hands the outer touch band its screen
  // room; a mouse has no band and keeps the calc without it. From `lg` the
  // stacked `lg:pointer-coarse:right-0` overrides the coarse form by holding
  // both variant bits, so it outranks it whatever order the bits have.
  dialog: `right-[max(-12px,calc((100%_+_env(safe-area-inset-left,0px)_+_env(safe-area-inset-right,0px)_-_100vw)/2))] pointer-coarse:right-[max(-12px,calc((100%_+_env(safe-area-inset-left,0px)_+_env(safe-area-inset-right,0px)_-_100vw)/2_+_4px))] lg:right-0 lg:pointer-coarse:right-0 lg:translate-x-1/3 ${HIT_BOTH_SIDES}`,
  choice: `right-[max(-12px,calc(100%_-_100vw_+_env(safe-area-inset-right,0px)))] lg:right-0 lg:translate-x-1/3 ${HIT_INWARD} lg:pointer-coarse:before:-left-[5px] lg:pointer-coarse:before:-right-[5px]`,
  // `100%` is the card's width and `100cqw` the overlay's content box. No `lg`
  // override is needed: the calc reaches its -12px cap once the gutter is 16px
  // or more.
  tight: `right-[max(-12px,calc((100%_-_100cqw)/2_-_0.75rem))] pointer-coarse:right-[max(-12px,calc((100%_-_100cqw)/2_-_0.75rem_+_4px))] ${HIT_BOTH_SIDES}`,
};

/** The restore tab is `fixed`, vertically centred on the right edge, 12px in,
 * 36x96. At 499px of height or less (a phone on its side, `useIsCompactHeight`'s
 * threshold) the right edge is crowded at that height: the status row wraps the
 * hand button up into it, the stack collapses to a tab there, and the board's
 * last cards end beside it. So there the tab is on the left edge instead, flush
 * with the safe area (the board frame keeps a lane for its touch width,
 * `PEEK_RESTORE_LANE`, so an open left-docked stack's card and a row's first
 * card start past it), 44px tall with its top 200px above the bottom edge (and any bottom
 * safe-area inset), never above the piles at the top, its chevron turned into the
 * board. A stack docked and collapsed on the left has its own tab on that edge,
 * at a height that follows the stack panel (the open game log or an enlarged
 * action bar can squeeze it anywhere up the edge). So there the restore tab
 * stands past it, 48px further in: at the default font size the two cannot meet
 * at any height.
 *
 * The game menu drops down that edge, the Un-actions menu opens up it, and panels (Settings, zone
 * viewers) open over the board, all beneath the tab's layer, so the tab is hidden while any
 * of them is open (`data-peek-yields`).
 *
 * Below `lg` the open game log takes the bottom half of the screen (`data-log-open`), so on a short
 * screen the board is under 250px tall and its land piles sit just above the log. There the tab
 * stands under the Game Menu button, clear of both.
 *
 * The attack picker's tab is positioned in the board column, which the open log halves, so every
 * `top` here is also held inside its box, but never above the Game Menu button's foot (3rem, plus the top inset and the offset the
 * connection banner pushes that button down by). A
 * column too short for that foot plus 44px puts the tab beside the button (`PEEK_RESTORE_BESIDE_MENU`).
 *
 * Its added 8px of touch area is always on the board side. */
export const PEEK_RESTORE_TAB = [
  "[@media(min-height:500px)]:right-[max(0.75rem,env(safe-area-inset-right,0px))]",
  "pointer-coarse:min-w-[36px] pointer-coarse:min-h-[44px]",
  // The picker stays inside the board column when the log is stacked.
  "max-lg:[body:has([data-log-open])_&]:[--spacing:4px]",
  `[@media(max-height:499px)]:top-[min(max(4rem,3rem_+_env(safe-area-inset-top,0px)_+_var(--game-top-overlay-offset,0px),calc(100%_-_12.5rem_-_env(safe-area-inset-bottom,0px))),max(3rem_+_env(safe-area-inset-top,0px)_+_var(--game-top-overlay-offset,0px),100%_-_2.75rem))]`,
  `[@media(max-height:499px)]:right-auto [@media(max-height:499px)]:left-[env(safe-area-inset-left,0px)]`,
  `[@media(max-height:499px)]:h-11 [@media(max-height:499px)]:translate-y-0 [@media(max-height:499px)]:[&>svg]:rotate-0`,
  `[body:has([data-peek-yields])_&]:[@media(max-height:499px)]:invisible`,
  `[body:has([data-testid=stack-collapsed-tab][data-dock=left])_&]:[@media(max-height:499px)]:left-[calc(3rem_+_env(safe-area-inset-left,0px))]`,
  // No bottom inset here: lifted by one, the tab would reach the power/toughness of the card above.
  `[body:has([data-testid=stack-collapsed-tab][data-dock=left])_&]:[@media(max-height:499px)]:top-[min(max(4rem,3rem_+_env(safe-area-inset-top,0px)_+_var(--game-top-overlay-offset,0px),calc(100%_-_12.5rem)),max(3rem_+_env(safe-area-inset-top,0px)_+_var(--game-top-overlay-offset,0px),100%_-_2.75rem))]`,
  // Important, to outrank the stack tab's rule above.
  `max-lg:[body:has([data-log-open])_&]:[@media(max-height:499px)]:top-[min(max(4rem,3rem_+_env(safe-area-inset-top,0px)_+_var(--game-top-overlay-offset,0px)),50dvh_-_44px)]!`,
  "pointer-coarse:before:absolute pointer-coarse:before:inset-y-0 pointer-coarse:before:content-['']",
  "[@media_not_all_and_(max-height:499px)]:pointer-coarse:before:-left-[9px] [@media_not_all_and_(max-height:499px)]:pointer-coarse:before:-right-px",
  `[@media(max-height:499px)]:pointer-coarse:before:-left-px [@media(max-height:499px)]:pointer-coarse:before:-right-[9px]`,
].join(" ");

/** The board frame's side of the left-edge restore tab (`PEEK_RESTORE_TAB` at 499px of height or
 * less): the frame starts past the tab's reach, 36px plus its 9px of added touch area on a coarse
 * pointer, so the layout plan lays the board's rows and an open left-docked stack out beside the tab
 * rather than under it. The board's rows start at the frame's edge, so no fixed height for the tab
 * can stay clear of them. A left-docked stack collapsed to its tab already holds that edge and the
 * restore tab stands past it, so no lane is kept then. */
export const PEEK_RESTORE_LANE = [
  "[body:has([data-peek-restore]:not([data-peek-tab=square]):not([data-restore-beside-menu])):not(:has([data-testid=stack-collapsed-tab][data-dock=left]))_&]:[@media(max-height:499px)]:ml-9",
  "[body:has([data-peek-restore]:not([data-peek-tab=square]):not([data-restore-beside-menu])):not(:has([data-testid=stack-collapsed-tab][data-dock=left]))_&]:[@media(max-height:499px)]:pointer-coarse:ml-[45px]",
].join(" ");

/** For a restore tab inside a size container as tall as the board column (the attack picker's): where
 * the open log leaves the column too short for the Game Menu button's foot (3rem) with 44px under it,
 * the tab stands beside the button, at the column's bottom. `[data-peek-tab]` outranks the log-open
 * `top` above. */
export const PEEK_RESTORE_BESIDE_MENU = [
  "[body:has([data-log-open])_&[data-peek-tab]]:[@container(max-height:calc(3rem_+_44px))]:left-[calc(3rem_+_2px_+_env(safe-area-inset-left,0px))]!",
  "[body:has([data-log-open])_&[data-peek-tab]]:[@container(max-height:calc(3rem_+_44px))]:top-[max(env(safe-area-inset-top,0px),100%_-_44px)]!",
].join(" ");

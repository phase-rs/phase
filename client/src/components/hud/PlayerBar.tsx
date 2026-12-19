import { turnPlateStyle } from "./turnPlate.ts";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import type { PlayerAvatarIdentity } from "../../services/playerAvatars.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { LifeBar } from "../controls/LifeBar.tsx";
import { LifeTotal } from "../controls/LifeTotal.tsx";
import { PhaseBarTiles, PhaseCurrentTile, PhaseTickTrack, PHASE_TILE_ORDER } from "../controls/PhaseStopBar.tsx";
import { PriorityModeChip } from "../controls/PriorityModeChip.tsx";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { UnderAttackOverlay } from "./UnderAttackOverlay.tsx";
import {
  HUD_ACTIVE_TURN_CLASSES,
  HUD_TONE_CLASSES,
  HudAvatar,
  HudAvatarFallback,
  type HudTone,
} from "./HudPlate.tsx";
import type { TurnStepText } from "./turnStepText.ts";

/** The bar's width, unscaled, as Tailwind classes: `w-[800px]` for a pointer
 *  that hovers, `touch-tablet:w-[970px]` on a touch screen of tablet size, whose
 *  44px targets need an 18px gap between the phase tiles and so a wider full
 *  arrangement. It is one size in every game state: mana, badges and the turn
 *  owner fill the room inside it and never widen it. Each holds the eleven phase
 *  tiles and a plate's usual trailing content; where the slot is narrower, the
 *  bar takes the slot, as before, and degrades inside it. */
const PLAYER_BAR_WIDTH_CLASS = "w-[800px] touch-tablet:w-[970px]";

/** How much of the bar its measured width can hold. `full` shows the eleven
 *  phase tiles and the trailing plate content inline; `compact` gives the
 *  tiles' room back to the trailing content and keeps only the current step;
 *  `collapsed` moves the trailing content (mana, badges, next-up) and the
 *  phase stops into one popover, leaving only the turn owner, life and the
 *  current step in the row. Each step is entered only when the rendered row
 *  actually overflows its slot, never at a fixed width. */
export type PlayerBarLayout = "full" | "compact" | "collapsed";

/** One degradation step per measurement pass: overflowing `full` gives the
 *  tiles' room back first (the brief's ordering), then the trailing content
 *  leaves the row. `collapsed` is terminal — the popover is the last resort.
 *  `contentChanged` re-enters `full` after the content shrank (mana spent, a
 *  badge gone) so the ladder can find the widest arrangement that now fits;
 *  the ladder itself only ever degrades, so one pass cannot oscillate. */
export function nextBarLayout(
  layout: PlayerBarLayout,
  overflowing: boolean,
  contentChanged = false,
): PlayerBarLayout {
  if (contentChanged) return "full";
  if (!overflowing) return layout;
  if (layout === "full") return "compact";
  if (layout === "compact") return "collapsed";
  return layout;
}

/** Padding-box width of `node` minus its horizontal padding: the room the
 *  bar's content actually has. `clientWidth` alone would miss a reserve change
 *  (the docked log, a scaled action rail) that lands in padding. */
function slotContentWidth(node: HTMLElement): number {
  const styles = window.getComputedStyle(node);
  const px = (value: string) => Number.parseFloat(value) || 0;
  return node.clientWidth - px(styles.paddingLeft) - px(styles.paddingRight);
}

/** True when `node`'s content is wider than the box it was given. `scrollWidth`
 *  is the cheap answer; the child boxes back it up for flex containers, where
 *  some browsers report `scrollWidth === clientWidth` for overflowing items.
 *  2px of slack absorbs integer rounding of sub-pixel text. */
function rowOverflows(node: HTMLElement): boolean {
  if (node.scrollWidth > node.clientWidth + 2) return true;
  const row = node.getBoundingClientRect();
  if (row.width === 0) return false;
  for (const child of node.children) {
    const box = child.getBoundingClientRect();
    if (box.width > 0 && box.right > row.right + 2) return true;
  }
  return false;
}

/** How much narrower the trailing row must get before it counts as a content
 *  shrink: a badge gone, a mana pip spent. The same 2px slack as
 *  {@link rowOverflows} keeps sub-pixel rounding from re-entering `full`. */
const TRAILING_SHRINK_SLACK_PX = 2;

/** Whether the inline trailing row narrowed at an unchanged arrangement. A
 *  narrowing means content left the row (the ladder may now fit wider); a
 *  widening only ever costs room. */
export function trailingContentShrank(
  previousWidth: number | null,
  width: number | null,
): boolean {
  return (
    previousWidth !== null
    && width !== null
    && width < previousWidth - TRAILING_SHRINK_SLACK_PX
  );
}

/** The bar's slot: the dock layer, whose content box is the room the bar has
 *  and does not follow the bar's own content. Every box between the two is
 *  content-sized. The docked log narrows the layer and the action rail's
 *  reserve pads it, so observing it covers both. Outside the dock, the nearest
 *  positioned box stands in. */
function findBarSlot(frame: HTMLElement): HTMLElement | null {
  const slot = frame.closest<HTMLElement>("[data-player-bar-slot]");
  if (slot !== null) return slot;
  let node = frame.parentElement;
  while (node) {
    if (window.getComputedStyle(node).position !== "static") return node;
    node = node.parentElement;
  }
  return null;
}

interface PlayerBarProps {
  playerId: PlayerId;
  /** Display name, used by the avatar's hover preview and accessible name. */
  label: string;
  /** Seat tone: emerald on your turn, lime while targetable, neutral otherwise. */
  tone: HudTone;
  /** Your own turn — adds the active-turn chrome (emerald glow). */
  active: boolean;
  seatColor?: string;
  underAttack: boolean;
  avatarIdentity?: PlayerAvatarIdentity | null;
  /** The turn-owner line, or a phase-stop tooltip while the seat is a target. */
  step: TurnStepText;
  /** Present only while this seat is a legal player target: clicking the
   *  avatar/life cluster answers the prompt with this seat. */
  onClick?: () => void;
  mana: ReactNode;
  trailing: ReactNode;
  nextUp: ReactNode;
  /** Turn mark style 1: fill the identity block with the seat colour. */
  turnActive?: boolean;
}

/**
 * The desktop local bar (mock-up `look: 'slim'`): one 54px row docked under
 * the hand — avatar, turn owner over the life total and life bar, the eleven
 * phase tiles, then everything the old plate showed. The frame has a fixed
 * base width and shrinks to fit its slot.
 *
 * The tiles are the `PhaseDot` authority, so the amber tick, click-to-
 * cycle stops, the done underline and the dimmed-later read all stay identical
 * to the old stacked row.
 *
 * Fit is measured, not assumed: the bar renders in its widest arrangement,
 * compares the rendered row against the room its slot gives it, and gives the
 * tiles' room back first (only the current step stays, named). If the trailing
 * content still does not fit, it moves into one popover — with the phase stops
 * — so no badge, mana pip or "next up" can be clipped away. A slot resize
 * resets the ladder, so growing the window (or closing the log) restores the
 * wider arrangements.
 */
export function PlayerBar({
  playerId,
  label,
  tone,
  active,
  seatColor,
  underAttack,
  avatarIdentity,
  step,
  onClick,
  mana,
  trailing,
  nextUp,
  turnActive = false,
}: PlayerBarProps) {
  const { t } = useTranslation("game");
  const avatar = usePlayerAvatarImage(avatarIdentity ?? null);
  const hasAvatarIdentity = avatarIdentity != null;
  const isDebugHighlighted = useUiStore(
    (s) => s.debugHighlightedPlayerId === playerId,
  );
  const frameRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const trailingRef = useRef<HTMLDivElement>(null);
  const [layout, setLayout] = useState<PlayerBarLayout>("full");
  // A render counter, not a value the layout reads: the slot-resize handler
  // bumps it to force the measurement pass below to run even when the ladder
  // is already at `full`.
  const [, bumpMeasureRevision] = useState(0);
  // Set when a layout change swaps the collapsed popover in or out, so the
  // mutation observer does not mistake our own DOM change for new content.
  const selfSwapRef = useRef(false);
  // The previous commit's arrangement and inline trailing-content width. A
  // content shrink (mana spent, a badge lost) is a width decrease at an
  // unchanged arrangement; re-entering `full` then finds the widest fit again.
  const prevLayoutRef = useRef(layout);
  const prevTrailingWidthRef = useRef<number | null>(null);
  // Re-enter the widest arrangement after the content shrank. The measurement
  // pass above runs before paint and degrades the row again to the widest
  // arrangement that fits, so this cannot oscillate.
  const restoreWidestLayout = useCallback(() => {
    setLayout((current) => nextBarLayout(current, false, true));
    bumpMeasureRevision((revision) => revision + 1);
  }, []);
  const gameState = useGameStore((s) => s.gameState);
  const moreOpenRef = useRef(false);
  // Set when the details popover closes with focus inside it: the re-measure
  // that follows replaces its trigger, and the keyboard must not lose its place.
  const refocusMoreRef = useRef(false);
  // The control matching `focused` on the bar, else the current step's.
  const shownPhaseControl = (focused?: Element) => {
    const shown = Array.from(contentRef.current?.querySelectorAll<HTMLElement>('button[aria-pressed]:not([data-testid="bar-manual"])') ?? [])
      .filter((tile) => tile.getClientRects().length > 0);
    const name = focused?.getAttribute("aria-label");
    return shown.find((tile) => tile.getAttribute("aria-label") === name)
      ?? shown.find((tile) => tile.dataset.phaseCurrent === "true")
      ?? shown[0]
      ?? null;
  };
  const TargetCluster = onClick ? "button" : "div";
  const hasTile = step.phase != null && PHASE_TILE_ORDER.includes(step.phase);
  const activeChrome = active ? ` ${HUD_ACTIVE_TURN_CLASSES[tone]}` : "";
  // The seat-colour identity fill never replaces a legal-target lime mark.
  const turnFill = turnActive && tone !== "lime";
  const tight = layout === "collapsed";
  const stepChip = hasTile ? null : (
    <span
      data-testid="bar-step-name"
      title={step.step}
      className={`flex h-7 items-center rounded-[7px] border border-cyan-300/45 bg-cyan-950/82 px-2 text-[11px] font-bold text-white ${
        tight ? "min-w-0 max-w-full" : "shrink-0 whitespace-nowrap"
      } ${
        layout === "full" ? "w-[4.125rem] justify-center overflow-hidden" : "w-[6.5rem] justify-center"
      }`}
    >
      <span className={tight ? "min-w-0 truncate" : undefined}>{step.step}</span>
    </span>
  );

  // Measured fit. Runs after every render and degrades at most one step per
  // pass; the pass that follows a `setLayout` re-measures the new row, so the
  // whole ladder settles before paint. Badges that change without a parent
  // render are caught by the mutation observer below.
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content) return;
    const trailingNode = trailingRef.current;
    // The inline trailing row exists only above `collapsed`; while collapsed it
    // lives in the popover, so the close handler re-measures instead.
    const trailingWidth = trailingNode?.scrollWidth ?? null;
    const previousLayout = prevLayoutRef.current;
    const previousWidth = prevTrailingWidthRef.current;
    prevLayoutRef.current = layout;
    prevTrailingWidthRef.current = trailingWidth;
    if (
      previousLayout === layout
      && trailingContentShrank(previousWidth, trailingWidth)
    ) {
      // The row shrank at an unchanged arrangement. Re-enter the widest one;
      // this pass cannot also measure a stale/still-clipped row.
      restoreWidestLayout();
      return;
    }
    const overflowing =
      rowOverflows(content) || (trailingNode !== null && rowOverflows(trailingNode));
    const next = nextBarLayout(layout, overflowing);
    if (next === layout) {
      if (refocusMoreRef.current) {
        refocusMoreRef.current = false;
        if (document.activeElement === document.body) {
          const more = Array.from(content.querySelectorAll<HTMLElement>("button"))
            .find((button) => button.getAttribute("aria-label") === t("playerBar.moreAria"));
          (more ?? shownPhaseControl())?.focus();
        }
      }
      return;
    }
    // Entering or leaving `collapsed` swaps the trailing row for the popover.
    // That DOM change reaches the mutation observer, which must not read it as
    // new content and reset the ladder — otherwise the two would oscillate.
    if (layout === "collapsed" || next === "collapsed") selfSwapRef.current = true;
    setLayout(next);
  });

  // Leaving `collapsed` unmounts the open popover with no close to report.
  useLayoutEffect(() => {
    if (layout !== "collapsed") moreOpenRef.current = false;
  }, [layout]);

  // Collapsed unmounts the trailing content, so nothing here can see it shrink.
  // Each new board gives the widest arrangement a fresh try, and the pass above
  // steps it down again before paint where it still does not fit. Not while the
  // popover is open: that would close it under the player.
  useLayoutEffect(() => {
    if (prevLayoutRef.current !== "collapsed" || moreOpenRef.current) return;
    // That try rebuilds the details trigger: keep the keyboard's place on it.
    const focused = document.activeElement;
    if (contentRef.current?.contains(focused) && focused?.getAttribute("aria-label") === t("playerBar.moreAria")) {
      refocusMoreRef.current = true;
    }
    restoreWidestLayout();
  }, [gameState, restoreWidestLayout, t]);

  // Giving room back only happens on a slot resize: that is the one input the
  // bar cannot see in its own box. `ResizeObserver` reports the slot's
  // content box, so a log toggle or a reserve change counts.
  useEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    // The slot is the positioned layer (`inset-x-0`); its width is the room the
    // bar has. Without one there is nothing independent to observe — the bar
    // itself is content-sized — so only the window listener can re-measure.
    const slot = findBarSlot(frame);
    const widthSource = slot ?? frame;
    let lastWidth = slotContentWidth(widthSource);
    let disposed = false;
    // `force` is for the window listener: it fires for height-only changes and
    // for a viewport the slot follows indirectly, so it must not rely on the
    // width guard. The observer keeps the guard: re-rendering the bar must not
    // feed its own width back in as a resize.
    const remeasure = (force = false) => {
      const width = slotContentWidth(widthSource);
      if (!force && width === lastWidth) return;
      lastWidth = width;
      setLayout("full");
      bumpMeasureRevision((revision) => revision + 1);
    };
    const onWindowResize = () => remeasure(true);
    window.addEventListener("resize", onWindowResize);
    const observer =
      typeof ResizeObserver === "undefined" || slot === null
        ? null
        : new ResizeObserver(() => remeasure());
    if (observer !== null && slot !== null) observer.observe(slot);
    // A badge, mana pip or counter can appear or disappear without this
    // component re-rendering (each one owns its own store subscription). Any
    // mutation gets a fresh measurement pass; the layout effect above compares
    // the trailing row's width and re-enters the widest arrangement when the
    // content shrank.
    const content = contentRef.current;
    const mutations =
      content === null || typeof MutationObserver === "undefined"
        ? null
        : new MutationObserver(() => {
            if (selfSwapRef.current) {
              selfSwapRef.current = false;
              return;
            }
            // Any content mutation gets a fresh measurement pass; the layout
            // effect above turns a width decrease into a wider arrangement.
            bumpMeasureRevision((revision) => revision + 1);
          });
    if (mutations !== null && content !== null) {
      mutations.observe(content, { childList: true, subtree: true, characterData: true });
    }
    // The first pass runs against fallback font metrics; a later-loading web
    // font can widen every label. Re-measure once the fonts settle.
    void document.fonts?.ready?.then(() => {
      if (!disposed) bumpMeasureRevision((revision) => revision + 1);
    });
    return () => {
      disposed = true;
      window.removeEventListener("resize", onWindowResize);
      observer?.disconnect();
      mutations?.disconnect();
    };
  }, []);

  return (
    <div
      ref={frameRef}
      className={`relative inline-flex min-w-0 max-w-full justify-center ${PLAYER_BAR_WIDTH_CLASS}`}
    >
      <div
        data-hud-plate=""
        data-player-bar-layout={layout}
        // The tone colours the border and text; the fill stays near-solid dark
        // on every turn, because hand cards run behind the bar and bright card
        // art shows through the mock-up's 90% glass, let alone a tinted 72%.
        className={`relative flex h-[54px] w-full min-w-0 max-w-full items-center rounded-[10px] border py-0 pl-[6px] ${tight ? "pr-[2px] touch-tablet:pr-[8px]" : "pr-[8px]"} transition-[border-color,background-color,box-shadow] duration-150 ${HUD_TONE_CLASSES[tone]}${activeChrome} !bg-slate-950/97`}
      >
        <span className="pointer-events-none absolute -top-2 right-2 z-20 flex">{nextUp}</span>
        {underAttack && (
          <>
            <UnderAttackOverlay />
            <span className="sr-only">{t("avatar.underAttack", { name: label })}</span>
          </>
        )}
        {isDebugHighlighted && (
          <div
            aria-hidden
            className="pointer-events-none absolute inset-0 z-30 rounded-[10px] outline-2 outline-fuchsia-300"
          />
        )}
        {/* The clipping layer sits inside the bar's own chrome so the
            under-attack ring and the attention glow are never cut. It clips
            sideways only, so a life change amount can rise out of the bar.
            Nothing is
            ever allowed to sit only under its edge: the measurement above
            degrades the row until it fits, and the last arrangement carries
            no content that is not also reachable from the popover. */}
        <div
          ref={contentRef}
          data-hud-bar-content=""
          className={`flex h-full min-w-0 flex-1 items-center overflow-x-clip whitespace-nowrap ${tight ? "gap-1 -mr-[4px] pr-[4px] touch-tablet:gap-[6px] touch-tablet:-mr-[11px] touch-tablet:pr-[11px]" : "gap-[10px] -mr-[2px] pr-[2px]"}`}
        >
        {/* Avatar + turn owner over the life total. While the seat is a legal
            target this whole cluster is the target button the plate used to
            be, so clicking the seat answers the prompt exactly as before. */}
        <TargetCluster
          type={onClick ? "button" : undefined}
          onClick={onClick}
          data-hud-target=""
          data-turn-active={turnActive ? "true" : undefined}
          className={`flex min-w-0 shrink-0 items-center gap-[10px] rounded-md px-1 py-0.5 text-left ${
            onClick ? "cursor-pointer" : ""
          }`}
          style={turnFill && seatColor ? turnPlateStyle(seatColor) : undefined}
        >
          {/* Ultra-narrow: drop the avatar so the life block, the named current
              step and the reach control still fit. The mock-up's 440px narrow
              bar keeps it. */}
          <span
            className={`${tight ? "hidden" : "hidden @min-[420px]:flex"} items-center gap-[10px]`}
          >
            {avatar.src ? (
              <HudAvatar
                label={label}
                avatarUrl={avatar.src}
                seatColor={seatColor}
                size="bar"
                onAvatarError={avatar.advanceFailedSource}
              />
            ) : hasAvatarIdentity ? (
              <HudAvatarFallback
                label={label}
                seatColor={seatColor}
                size="bar"
                isLoading={avatar.isLoading}
              />
            ) : null}
            {!hasAvatarIdentity && seatColor ? (
              <span
                aria-hidden
                className="h-2.5 w-2.5 shrink-0 rounded-full ring-1 ring-black/30"
                style={{ backgroundColor: seatColor }}
              />
            ) : null}
          </span>
          {/* One life-block width at every name length. Only the final,
              collapsed layout shortens it to reserve the persistent mode and
              Manual chips; the turn owner's full name remains its tooltip. */}
          <div className={`flex flex-col items-start ${tight ? "w-[76px] min-w-[76px]" : "w-[104px] min-w-[104px]"}`}>
            <span className="flex max-w-full items-center gap-1">
              <span
                data-testid="bar-turn-owner"
                title={step.turn}
                className={`block max-w-full truncate font-bold uppercase leading-[11px] tracking-[0.12em] ${turnFill ? "text-[10px] text-white" : "text-[9px]"} ${turnFill ? "" : step.tone}`}
              >
                {step.turn}
              </span>
            </span>
            {/* The mock-up's stack inside the bar: 11px turn line, 25px
                life, 3px gap, 4-5px bar. The shared life total carries its own
                padding and line height, which would push past the bar. */}
            <div data-testid="bar-life" className="flex leading-none [&_span]:!py-0 [&_span]:!leading-[25px]">
              <LifeTotal playerId={playerId} size="lg" hideLabel pop />
            </div>
            <div className="mt-[3px] w-full leading-none">
              <LifeBar playerId={playerId} />
            </div>
          </div>
        </TargetCluster>
        {!tight && <span aria-hidden className="h-[30px] w-px shrink-0 bg-white/14" />}
        {/* Wide: every step tile, in three groups. */}
        <div
          className={`${layout === "full" ? "flex" : "hidden"} shrink-0 items-center gap-[10px]`}
        >
          {stepChip}
          <PhaseTickTrack enabled={layout === "full"}><PhaseBarTiles /></PhaseTickTrack>
        </div>
        {/* Narrow: the current step alone, named while there is room. Its
            group never shrinks below the 28px tile face. */}
        <div
          className={`${layout === "full" ? "hidden" : "flex"} ${
            tight ? `${hasTile ? "min-w-7" : "min-w-0"} shrink` : "shrink-0"
          } items-center gap-[6px] touch-tablet:mr-[10px]`}
        >
          {stepChip}
          <PhaseTickTrack enabled={layout !== "full"}>
            {step.phase != null && hasTile ? <PhaseCurrentTile phase={step.phase} /> : null}
          </PhaseTickTrack>
        </div>
        {/* Compact only: the stop popover beside the current tile. Mounted in
            every arrangement and hidden by class, so an arrangement change
            never remounts the popover; the collapsed arrangement carries the
            stops inside the "more" popover instead. */}
        <div className={`${layout === "compact" ? "flex" : "hidden"} shrink-0 items-center`}>
          <PopoverMenu
            ariaLabel={t("phaseStop.chipAria", { phase: step.step })}
            menuWidthPx={248}
            ownsActivationKeys
            focusWhenTriggerHidden={shownPhaseControl}
            triggerClassName="relative flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/10 bg-slate-950/90 text-sm font-bold text-slate-300 hover:border-white/20 hover:text-white before:absolute before:-inset-[3px] before:content-[''] touch-tablet:before:-inset-[9px]"
          >
            {(close) => (
              <div
                className="flex flex-col gap-2 p-2"
                onClick={() => close()}
              >
                <span className="text-[11px] font-semibold text-slate-300">
                  {t("phaseStop.sheetTitle")}
                </span>
                <div data-testid="bar-phase-stops" className="flex flex-wrap gap-1">
                  <PhaseBarTiles className="flex-wrap" />
                </div>
              </div>
            )}
          </PopoverMenu>
        </div>
        {/* Mana, badges, storm, score, next-up — the plate's content. Inline
            while it fits; otherwise behind one popover that also carries the
            phase stops, so every item stays clickable. */}
        {layout === "collapsed" ? (
          <PopoverMenu
            ariaLabel={t("playerBar.moreAria")}
            menuWidthPx={248}
            ownsActivationKeys
            // The trailing content is unmounted while collapsed, so a mana
            // spend or badge loss inside the popover is invisible to the
            // content observer. Re-measure when the popover closes: the widest
            // arrangement that now fits comes back.
            onOpenChange={(open) => {
              moreOpenRef.current = open;
              if (!open) {
                refocusMoreRef.current = document.activeElement !== document.body;
                restoreWidestLayout();
              }
            }}
            triggerClassName="relative flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/10 bg-slate-950/90 text-sm font-bold text-slate-300 hover:border-white/20 hover:text-white before:absolute before:-inset-[3px] before:content-[''] touch-tablet:before:-inset-[9px]"
          >
            {() => (
              <div className="flex flex-col gap-2 p-2">
                <span className="text-[11px] font-semibold text-slate-300">
                  {t("playerBar.detailsTitle")}
                </span>
                {/* Same target affordance the plate's trailing row had: while
                    this seat is a legal target, a tap on a badge answers the
                    prompt. The stop row below keeps its own click meaning. */}
                <div
                  onClick={onClick}
                  className={`flex flex-wrap items-center gap-1.5 ${onClick ? "cursor-pointer" : ""}`}
                >
                  {mana}
                  {trailing}
                </div>
                <div data-testid="bar-phase-stops" className="flex flex-wrap gap-1">
                  <PhaseBarTiles className="flex-wrap" />
                </div>
              </div>
            )}
          </PopoverMenu>
        ) : (
          <div
            ref={trailingRef}
            data-hud-bar-trailing=""
            onClick={onClick}
            className={`flex min-w-0 max-h-[38px] items-center gap-1.5 overflow-hidden ${onClick ? "cursor-pointer" : ""}`}
          >
            {mana}
            {trailing}
          </div>
        )}
        <div className={`ml-auto flex shrink-0 items-center ${tight ? "touch-tablet:pl-0.5" : ""}`}>
          <PriorityModeChip />
        </div>
        </div>
      </div>
    </div>
  );
}

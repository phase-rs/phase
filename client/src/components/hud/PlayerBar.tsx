import { BAR_REFIT_EVENT } from "./barRefit";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import { flushSync } from "react-dom";
import { useTranslation } from "react-i18next";

import type { ManaUnit, Phase, PlayerId } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import type { PlayerAvatarIdentity } from "../../services/playerAvatars.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { groupManaPoolUnits } from "../../viewmodel/manaPoolGroups.ts";
import { LifeTotal } from "../controls/LifeTotal.tsx";
import { PhaseBarTiles, PhaseCurrentTile, PHASE_TILE_ORDER } from "../controls/PhaseStopBar.tsx";
import { TwoMainsTrack, useStepLabel } from "../controls/TwoMainsTrack.tsx";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { PriorityModeChip } from "../controls/PriorityModeChip.tsx";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import {
  type HudTone,
} from "./HudPlate.tsx";
import type { TurnStepText } from "./turnStepText.ts";
import { useRowGlide } from "./useRowGlide.ts";

/** Badges shown in the row before the rest moves behind "+N", widest first. */
const BADGE_CAPS = [Infinity, 3, 2, 1, 0] as const;

/** Scratch strip mock-ups: the densest step of the fit ladder (five step groups). */
const STRIP_MAX_DENSITY = 5;
const NO_MANA: ManaUnit[] = [];
/** From this level the steps are five group tiles; level 5 only shrinks the mana pips and badges further. */
const STRIP_GROUPED_DENSITY = 4;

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
  // Items mid-glide are drawn (and scrolled to) away from where they rest:
  // judge by layout positions alone, or each movement would fold the row again.
  if ((node.getAnimations?.({ subtree: true }).length ?? 0) > 0) {
    return Array.from(node.children).some((child) =>
      child instanceof HTMLElement && child.offsetLeft + child.offsetWidth > node.clientWidth + 2);
  }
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

/** The current step's name in one fixed-width slot beside the turn label: the tiles never change size, so a step change
 *  moves nothing here either; the new name fades in (opacity only). */
function StepNameSlot({ phase }: { phase: Phase }) {
  const label = useStepLabel(phase);
  const ref = useRef<HTMLSpanElement>(null);
  const shown = useRef(label);
  const pace = usePresentationPace();
  useLayoutEffect(() => {
    const node = ref.current;
    if (node && shown.current !== label && pace > 0 && !document.hidden && typeof node.animate === "function"
      && !window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      node.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 180 * pace, easing: "ease-out" });
    }
    shown.current = label;
  }, [label, pace]);
  // A name that does not fit its fixed slot on one line breaks onto two small lines instead of being cut (index.css, [data-wrap]).
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const fit = () => {
      node.removeAttribute("data-wrap");
      if (/\s/.test(node.textContent ?? "") && node.scrollWidth > node.clientWidth) node.setAttribute("data-wrap", "");
    };
    fit();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(fit);
    observer?.observe(node);
    return () => observer?.disconnect();
  }, [label]);
  return <span ref={ref} data-testid="bar-step-name-slot" className="two-mains-step-slot">{label}</span>;
}

/** Scratch strip mock-ups: the seat's identity beside its life total. */
function StripAvatar({ label, seatColor, avatarIdentity }: { label: string; seatColor?: string; avatarIdentity?: PlayerAvatarIdentity | null }) {
  const avatar = usePlayerAvatarImage(avatarIdentity ?? null);
  return (
    <span aria-hidden className="two-mains-avatar" style={{ "--seat": seatColor ?? "#94a3b8" } as CSSProperties}>
      {avatar.src ? (
        <img src={avatar.src} alt="" draggable={false} onError={() => avatar.advanceFailedSource(avatar.src as string)} />
      ) : label.charAt(0).toUpperCase()}
    </span>
  );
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
 * The local player's row along the bottom ("Two mains"): life, mana, badges,
 * the turn's two main phases with combat between them, and the pass-mode and
 * mana controls. No box; a dark fade keeps it readable over the hand.
 *
 * Fit is measured: where the row overflows its slot, badges first move behind
 * "+N", then the combat steps that are not current become icons, and last the
 * contents move into one popover. A slot resize or a new step starts again from
 * the widest form. The life total does not move when combat opens: the row
 * grows to the right of it while there is room.
 */
export function PlayerBar({
  playerId,
  label,
  tone,
  seatColor,
  avatarIdentity,
  underAttack,
  step,
  onClick,
  mana,
  trailing,
  nextUp,
  turnActive = false,
}: PlayerBarProps) {
  const { t } = useTranslation("game");
  const isDebugHighlighted = useUiStore(
    (s) => s.debugHighlightedPlayerId === playerId,
  );
  const frameRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const trailingRef = useRef<HTMLDivElement>(null);
  const [layout, setLayout] = useState<PlayerBarLayout>("full");
  const badgesRef = useRef<HTMLDivElement>(null);
  const tilesRef = useRef<HTMLDivElement>(null);
  // Which of BADGE_CAPS the row uses, and how many badges there are.
  const [capStep, setCapStep] = useState(0);
  const [badgeCount, setBadgeCount] = useState(0);
  const badgeCap = BADGE_CAPS[capStep];
  const hiddenBadges = Math.max(0, badgeCount - badgeCap);
  // What a `compact` row still too wide gives up: mana behind its total (1),
  // then the turn owner's name (2).
  const [fold, setFold] = useState(0);
  // Scratch strip mock-ups: the bar never folds into a popover. Overflow steps density 0..4
  // (names to a dot, smaller pips and tiles, a compact step row, five groups) first.
  const [density, setDensity] = useState(0);
  // Past the tightest level, all the steps behind one tile (the strip had less room than five tiles at 44px need).
  const [gathered, setGathered] = useState(false);
  // After the steps are gathered, a bar still too narrow (a rail saved at 200% leaves ~240px) loses the step name and the turn dot:
  // the one steps tile (marked current) and its menu still say which step it is.
  const [bare, setBare] = useState(false);
  // Past that, the avatar goes too (a rail and the piles both saved at 200% with the log open leave the row ~165px at 1024).
  const [tiny, setTiny] = useState(false);
  const manaTotal = useGameStore((s) => s.gameState?.players[playerId]?.mana_pool.mana.length ?? 0);
  // How many pips the pool shows (units of one kind share a pip).
  const pipGroups = useGameStore((s) => groupManaPoolUnits(s.gameState?.players[playerId]?.mana_pool.mana ?? NO_MANA).length);
  // At the tightest level the pips stack in rows; two or more would wrap onto a second row, so they sit behind one count chip
  // (a tap opens them). A single pip stays a pip.
  const stripCountChip = density >= STRIP_MAX_DENSITY && pipGroups >= 2;
  // The previous commit's arrangement and inline trailing-content width. A
  // content shrink (mana spent, a badge lost) is a width decrease at an
  // unchanged arrangement; re-entering `full` then finds the widest fit again.
  // The arrangement includes what is folded: folding narrows the row too, and
  // reading that as a shrink would unfold and fold it for ever.
  const arrangement = `${layout}:${capStep}:${fold}:${density}:${stripCountChip ? 1 : 0}:${gathered ? 1 : 0}:${bare ? 1 : 0}:${tiny ? 1 : 0}`;
  const prevArrangementRef = useRef(arrangement);
  // The closed steps the player opened in place.
  // A render counter, not a value the layout reads: the slot-resize handler
  // bumps it to force the measurement pass below to run even when the ladder
  // is already at `full`.
  const [, bumpMeasureRevision] = useState(0);
  // Set when a layout change swaps the collapsed popover in or out, so the
  // mutation observer does not mistake our own DOM change for new content.
  const selfSwapRef = useRef(false);
  const prevTrailingWidthRef = useRef<number | null>(null);
  // Re-enter the widest arrangement after the content shrank. The measurement
  // pass above runs before paint and degrades the row again to the widest
  // arrangement that fits, so this cannot oscillate.
  const restoreWidestLayout = useCallback(() => {
    setCapStep(0);
    setFold(0);
    setDensity(0);
    setGathered(false);
    setBare(false);
    setTiny(false);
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
      ?? shown.find((tile) => tile.dataset.phaseCurrent === "true" || tile.dataset.phaseNow === "true")
      ?? shown[0]
      ?? null;
  };
  const TargetCluster = onClick ? "button" : "div";
  const hasTile = step.phase != null && PHASE_TILE_ORDER.includes(step.phase);
  const tight = layout === "collapsed";
  const stepChip = hasTile ? null : (
    <span
      data-testid="bar-step-name"
      title={step.step}
      className={`flex h-7 items-center rounded-[7px] border border-cyan-300/45 bg-cyan-950/82 px-2 text-[11px] font-bold text-white ${
        tight ? "min-w-0 max-w-full" : "shrink-0 whitespace-nowrap"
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
    const previousArrangement = prevArrangementRef.current;
    const previousWidth = prevTrailingWidthRef.current;
    prevArrangementRef.current = arrangement;
    prevTrailingWidthRef.current = trailingWidth;
    if (
      previousArrangement === arrangement
      && trailingContentShrank(previousWidth, trailingWidth)
    ) {
      // The row shrank at an unchanged arrangement. Re-enter the widest one;
      // this pass cannot also measure a stale/still-clipped row.
      restoreWidestLayout();
      return;
    }
    const overflowing = rowOverflows(content);
    const count = badgesRef.current?.children.length ?? badgeCount;
    if (count !== badgeCount) setBadgeCount(count);
    if (overflowing && density < STRIP_MAX_DENSITY) {
      setDensity(density + 1);
      return;
    }
    // Badges give up room (behind "+N") before the phase names do.
    if (overflowing && layout === "full" && capStep < BADGE_CAPS.length - 1 && count > BADGE_CAPS[capStep + 1]) {
      setCapStep(capStep + 1);
      return;
    }
    // The fit levels answer overflow first. Only when the tightest level still overflows, the pips give way to
    // one count chip (a tap opens them), so the row keeps its spacing and its 44px targets.
    if (overflowing && density >= STRIP_MAX_DENSITY && fold === 0 && manaTotal > 0) {
      setFold(1);
      return;
    }
    // The step tiles, 44px each, are the one thing left to give: all the steps go behind one tile.
    if (overflowing && density >= STRIP_MAX_DENSITY && (fold > 0 || manaTotal === 0) && !gathered) {
      setGathered(true);
      return;
    }
    if (overflowing && gathered && !bare) {
      setBare(true);
      return;
    }
    if (overflowing && bare && !tiny) {
      setTiny(true);
      return;
    }
    if (refocusMoreRef.current) {
      refocusMoreRef.current = false;
      if (document.activeElement === document.body) {
        const more = Array.from(content.querySelectorAll<HTMLElement>("button"))
          .find((button) => button.getAttribute("aria-label") === t("playerBar.moreAria"));
        (more ?? shownPhaseControl())?.focus();
      }
    }
  });

  // A new step changes what the row holds: start again from the widest form.
  useLayoutEffect(() => {
    if (!moreOpenRef.current) restoreWidestLayout();
  }, [step.phase, restoreWidestLayout]);

  // The row stays centred on the hand's centre line in every state: it grows
  // from the middle and `useRowGlide` carries the move.
  const snapGlideRef = useRef(false);
  useRowGlide(frameRef, snapGlideRef);

  // The strip's face hugs the row: its width is the row's width plus even padding (index.css reads --strip-hug), so
  // there is no dead tail when the controls are fewer than the room.
  useLayoutEffect(() => {
    const frame = frameRef.current;
    const slot = frame ? findBarSlot(frame) : null;
    if (!frame || !slot || typeof ResizeObserver === "undefined") return;
    const publish = () => slot.style.setProperty("--strip-hug", `${Math.ceil(frame.getBoundingClientRect().width)}px`);
    publish();
    const observer = new ResizeObserver(publish);
    observer.observe(frame);
    return () => { observer.disconnect(); slot.style.removeProperty("--strip-hug"); };
  }, []);

  // Leaving `collapsed` unmounts the open popover with no close to report.
  useLayoutEffect(() => {
    if (layout !== "collapsed") moreOpenRef.current = false;
  }, [layout]);

  // Collapsed unmounts the trailing content, so nothing here can see it shrink.
  // Each new board gives the widest arrangement a fresh try, and the pass above
  // steps it down again before paint where it still does not fit. Not while the
  // popover is open: that would close it under the player.
  useLayoutEffect(() => {
    if (!prevArrangementRef.current.startsWith("collapsed") || moreOpenRef.current) return;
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
      // A control that had the keyboard (or an open step menu that did) may leave with the old fit: the one tile that gathered
      // the steps, a group tile. Note it now; the new fit's own control for the same step takes the focus below.
      const active = document.activeElement;
      const heldFocus = active instanceof HTMLElement && active !== document.body
        && (contentRef.current?.contains(active) || active.closest("[data-popover-menu]") !== null)
        ? active : null;
      // A resize callback runs after layout and before paint, but React would schedule these updates after the paint:
      // the first frame at a new width would show the old fit. Flushing makes the whole ladder settle before that frame.
      snapGlideRef.current = true;
      try {
        flushSync(() => {
          setLayout("full");
          setCapStep(0);
          setFold(0);
          setDensity(0);
          setGathered(false);
          setBare(false);
          setTiny(false);
          bumpMeasureRevision((revision) => revision + 1);
        });
      } finally {
        snapGlideRef.current = false;
      }
      if (heldFocus && (!heldFocus.isConnected || document.activeElement === document.body)) shownPhaseControl(heldFocus)?.focus();
    };
    const onWindowResize = () => remeasure(true);
    window.addEventListener("resize", onWindowResize);
    // A reserve that changed says so (barRefit.ts): the width guard skips it when the slot's room did not move.
    const onReserveChange = () => remeasure();
    window.addEventListener(BAR_REFIT_EVENT, onReserveChange);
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
      window.removeEventListener(BAR_REFIT_EVENT, onReserveChange);
      observer?.disconnect();
      mutations?.disconnect();
    };
  }, []);

  return (
    <div
      ref={frameRef}
      data-two-mains=""
      data-turn-mine={turnActive ? "" : undefined}
      data-density={density}
      className="relative inline-flex w-max min-w-0 max-w-full justify-center"
      style={{ "--turn": seatColor ?? "#2dd4bf" } as CSSProperties}
    >
      <div
        data-hud-plate=""
        data-player-bar-layout={layout}
        data-bare={bare ? "" : undefined}
        data-tiny={tiny ? "" : undefined}
        className="two-mains-row relative flex w-full min-w-0 max-w-full items-center px-3"
      >
        <span aria-hidden className="two-mains-fade" />
        {underAttack && (
          <>
            {/* The docked strip already carries the rose tint and edge line; a ring and glow round its faded ends read as a stray circle. */}
                        <span className="sr-only">{t("avatar.underAttack", { name: label })}</span>
          </>
        )}
        {isDebugHighlighted && (
          <div
            aria-hidden
            className="pointer-events-none absolute inset-0 z-30 rounded-[10px] outline-2 outline-fuchsia-300"
          />
        )}
        {/* Clips sideways only, so a life change amount can rise out of the row. */}
        <div
          ref={contentRef}
          data-hud-bar-content=""
          className={`relative flex h-full min-w-0 flex-1 items-center overflow-x-clip whitespace-nowrap pl-4 ${tight ? "gap-1" : "gap-6 max-[1499px]:gap-3"}`}
        >
        <div className="two-mains-left">
        {/* Life. While the seat is a legal target it is the button that answers
            the prompt. */}
        <TargetCluster
          type={onClick ? "button" : undefined}
          onClick={onClick}
          onKeyDown={onClick ? keepActivationKeysLocal : undefined}
          data-hud-target=""
          style={{ "--seat-cap": seatColor ?? "#94a3b8" } as CSSProperties}
          data-turn-active={turnActive ? "true" : undefined}
          title={`${label} - ${step.turn}`}
          className={`relative flex min-w-9 shrink-0 items-center justify-center rounded-md px-0.5 ${tone === "lime" ? "cursor-pointer ring-2 ring-lime-300" : ""}`}
        >
          {<StripAvatar label={label} seatColor={seatColor} avatarIdentity={avatarIdentity} />}
          <div data-glide="life" data-testid="bar-life" className="two-mains-life flex leading-none [&_span]:!py-0">
            <LifeTotal playerId={playerId} size="lg" hideLabel pop />
          </div>
        </TargetCluster>
        {/* Mana, then badges. Those that do not fit open from "+N". Collapsed
            moves both, with every phase stop, into one popover. */}
        {layout === "collapsed" ? (
          <PopoverMenu
            ariaLabel={t("playerBar.moreAria")}
            menuWidthPx={248}
            ownsActivationKeys
            // The trailing content is unmounted while collapsed, so a mana
            // spend or badge loss inside the popover is invisible to the
            // content observer. Re-measure when the popover closes.
            onOpenChange={(open) => {
              moreOpenRef.current = open;
              if (!open) {
                refocusMoreRef.current = document.activeElement !== document.body;
                restoreWidestLayout();
              }
            }}
            triggerClassName="relative flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/10 bg-slate-950/90 text-sm font-bold text-slate-300 before:absolute before:-inset-[3px] before:content-[''] touch-tablet:before:-inset-[9px]"
          >
            {() => (
              <div className="flex flex-col gap-2 px-3 py-2">
                <span className="text-[11px] font-semibold text-slate-300">{t("playerBar.detailsTitle")}</span>
                <div onClick={onClick} className={`flex flex-wrap items-center gap-1.5 ${onClick ? "cursor-pointer" : ""}`}>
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
            className={`flex shrink-0 items-center gap-1.5 empty:hidden ${onClick ? "cursor-pointer" : ""}`}
          >
            <span aria-hidden className="two-mains-div" />
            {(fold > 0 || stripCountChip) && manaTotal > 0 ? (
              <PopoverMenu
                ariaLabel={t("playerBar.detailsTitle")}
                variant="dialog"
                menuWidthPx={248}
                ownsActivationKeys
                matchTriggerScale
                renderTrigger={({ ref, open, toggle }) => (
                  <button
                    ref={ref}
                    type="button"
                    data-glide="mana"
                    data-testid="bar-folded-mana"
                    aria-label={t("playerBar.manaTotal", { total: manaTotal })}
                    aria-expanded={open}
                    onClick={(event) => { event.stopPropagation(); toggle(event); }}
                    onKeyDown={keepActivationKeysLocal}
                    className="flex h-6 min-w-6 shrink-0 items-center justify-center rounded-full border border-cyan-300/55 bg-cyan-950 px-1 text-[11px] font-bold text-white"
                  >
                    {manaTotal}
                  </button>
                )}
              >
                {() => <div className="flex flex-wrap items-center gap-2 p-3">{mana}</div>}
              </PopoverMenu>
            ) : (
              <span data-glide="mana" className="flex empty:hidden">{mana}</span>
            )}
            <span aria-hidden className="two-mains-div" />
            <div
              ref={badgesRef}
              data-plate-badges=""
              data-badge-cap={Number.isFinite(badgeCap) ? badgeCap : undefined}
              className="flex items-center gap-1 empty:hidden"
            >
              {trailing}
            </div>
            {hiddenBadges > 0 && (
              <PopoverMenu
                ariaLabel={t("playerBar.detailsTitle")}
                variant="dialog"
                menuWidthPx={248}
                ownsActivationKeys
                matchTriggerScale
                renderTrigger={({ ref, open, toggle }) => (
                  <button
                    ref={ref}
                    type="button"
                    data-testid="bar-more-badges"
                    aria-label={`${t("playerBar.detailsTitle")} +${hiddenBadges}`}
                    aria-expanded={open}
                    onClick={(event) => { event.stopPropagation(); toggle(event); }}
                    onKeyDown={keepActivationKeysLocal}
                    className="flex h-6 min-w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/15 bg-slate-900 px-1 text-[11px] font-bold text-slate-200"
                  >
                    +{hiddenBadges}
                  </button>
                )}
              >
                {() => <div data-more-badges={badgeCap} className="flex flex-wrap items-center gap-2 p-3">{trailing}</div>}
              </PopoverMenu>
            )}
          </div>
        )}
        {/* Whose turn, in words, only when it is not yours; always read out. */}
        <span
          data-glide={fold > 1 ? undefined : `who-${step.turn}`}
          data-testid="bar-turn-owner"
          title={step.turn}
          className={fold > 1 ? "sr-only" : "two-mains-who"}
        >
          {step.turn}
        </span>
        {step.phase != null && hasTile ? <span aria-hidden className="two-mains-div" /> : null}
        {step.phase != null && hasTile ? <StepNameSlot phase={step.phase} /> : null}
        </div>
        {layout === "collapsed" ? (
          <div className="flex min-w-0 shrink items-center gap-1.5 touch-tablet:mx-5">
            {stepChip}
            {step.phase != null && hasTile ? <PhaseCurrentTile phase={step.phase} /> : null}
          </div>
        ) : gameState == null ? null : (
          // Before the game state there is no step to show: the bar is main's placeholder (life 0 and the mode chips, no tiles),
          // not a row of eleven unfitted tiles that the first state then regroups.
          <div ref={tilesRef} className="two-mains-steps flex shrink-0 items-center gap-1.5">
            {stepChip}
            <TwoMainsTrack grouped={density >= STRIP_GROUPED_DENSITY} gathered={gathered} />
          </div>
        )}
        <div className="two-mains-right">
        <span className="flex shrink-0 items-center empty:hidden">{nextUp}</span>
        <div data-glide="modes" className="two-mains-modes flex shrink-0 items-center">
          <PriorityModeChip />
        </div>
        </div>
        </div>
      </div>
    </div>
  );
}

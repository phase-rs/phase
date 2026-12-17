import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { resolveGameLayout } from "../components/flexlayout/gameLayout.ts";
import { HAND_STAGGER_SECONDS, HAND_TWEEN_SECONDS, type HandDemand } from "../components/hand/handFanPresentation.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { observeViewportSize, screenScale } from "../utils/screenScale.ts";
import { COLLAPSED_PEEK_PX, stackFootprint } from "../components/stack/stackLayout.ts";
import { RAIL_PARTS } from "./useRailFootprintReserve.ts";
import { scrollportRect, visibleRect } from "../utils/visibleRect.ts";

// These widgets can cross a stationary stack without resizing the board.
const MOVABLE_CHROME = '[data-flex-zone="playerHud"], [data-flex-zone="opponentHud"], [data-flex-zone="actionRail"]';

const HUD_SURFACES = "[data-player-hud], [data-player-bar-layout], [data-player-hud-side-controls]";

function overlapsPanel(element: Element, panel: DOMRect) {
  const b = visibleRect(element);
  if (!b.width || !b.height) return false;
  // A free rail may paint outside its dock. Only a scrolling dock
  // clips its controls to the usable area inside the scrollbar.
  const dock = element.closest("[data-action-dock]");
  const clip = dock && getComputedStyle(dock).overflowY === "auto" ? scrollportRect(dock) : b;
  return Math.max(b.left, panel.left, clip.left) < Math.min(b.right, panel.right, clip.right)
    && Math.max(b.top, panel.top, clip.top) < Math.min(b.bottom, panel.bottom, clip.bottom);
}

/** The frame is sized only by its parent. The three observed children have
 * intrinsic block sizes; never observe the tracks that consume those sizes. */
export function useGameLayout(split: boolean, mobile: boolean, compact: boolean) {
  const root = useRef<HTMLDivElement>(null);
  const battlefield = useRef<HTMLDivElement>(null);
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const railScale = usePreferencesStore((s) => s.flexLayout.scales?.actionRail ?? 1);
  const actionRailOffset = usePreferencesStore((s) => s.flexLayout.widgets.actionRail);
  const railDocked = !actionRailOffset || (actionRailOffset.dx === 0 && actionRailOffset.dy === 0);
  const [placedRail, setPlacedRail] = useState(actionRailOffset);
  useLayoutEffect(() => {
    const rail = root.current?.querySelector<HTMLElement>('[data-flex-zone="actionRail"]');
    if (!rail || railDocked || mobile || compact) return;
    // A saved offset can be clamped after resizing. Reserve only the
    // actual translation, without writing that temporary fit to storage.
    const measure = () => {
      const transform = getComputedStyle(rail).transform;
      const { e: dx, f: dy } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      setPlacedRail((prev) => prev?.dx === dx && prev.dy === dy ? prev : { dx, dy });
    };
    measure();
    const observer = new MutationObserver(measure);
    observer.observe(rail, { attributes: true, attributeFilter: ["style"] });
    return () => observer.disconnect();
  }, [railDocked, mobile, compact]);
  const pileScale = usePreferencesStore((s) => s.flexLayout.scales?.playerPiles ?? 1);
  const stackSide = usePreferencesStore((s) => s.stackDockSide);
  const [stackWidth, setStackWidth] = useState(0);
  const [stackBlocker, setStackBlocker] = useState<{ element: Element; panel: DOMRect } | null>(null);
  const savedStack = usePreferencesStore((s) => s.flexLayout.widgets.stackPanel);
  // A collapsed stack always uses the edge tab, even when the expanded
  // stack is manually placed. Its full wrapper is transparent.
  const tabOnly = stackWidth === COLLAPSED_PEEK_PX;
  const stackOffset = tabOnly ? undefined : savedStack;
  const [hand, setHand] = useState<HandDemand>({ count: 0, cardHeight: 0, reach: 0, organizer: false });
  const [sizes, setSizes] = useState(() => ({
    width: window.innerWidth, height: window.innerHeight, scale: screenScale(),
    portrait: window.innerWidth <= window.innerHeight,
    railHeight: 0, pileWidth: 0, pileHeight: 0, barHeight: 0, barRise: 0, referenceCardHeight: 0, gestureInset: 0,
    viewportWidth: window.innerWidth, viewportHeight: window.innerHeight,
  }));
  useLayoutEffect(() => {
    const frame = root.current;
    if (!frame) return;
    const rail = frame.querySelector<HTMLElement>('[data-flex-zone="actionRail"]');
    const piles = frame.querySelector<HTMLElement>('[data-flex-zone="playerPiles"]');
    const bar = frame.querySelector<HTMLElement>("[data-player-bar-slot]");
    const reference = frame.querySelector<HTMLElement>("[data-hand-reference]");
    const row = frame.querySelector<HTMLElement>('[data-flex-zone="player-row"]');
    const measure = () => {
      // Only a docked bar carries the hand: one dragged up the board would
      // drag the cards over the field with it.
      const plate = bar?.querySelector<HTMLElement>("[data-player-bar-layout]");
      const rise = plate && row ? Math.ceil(row.getBoundingClientRect().bottom - plate.getBoundingClientRect().top) : 0;
      const next = {
        width: frame.clientWidth || window.innerWidth, height: frame.clientHeight || window.innerHeight,
        portrait: window.innerWidth <= window.innerHeight, scale: screenScale(),
        railHeight: rail?.offsetHeight ?? 0, barHeight: bar?.offsetHeight ?? 0,
        barRise: bar && rise > 0 && rise <= bar.offsetHeight + 16 ? rise : 0,
        referenceCardHeight: reference?.offsetHeight ?? 0,
        gestureInset: reference?.getBoundingClientRect().width ?? 0,
        pileWidth: piles?.offsetWidth ?? 0, pileHeight: piles?.offsetHeight ?? 0,
        // The frame's own width/height already exclude the log column and any
        // top overlay (they are siblings in the grid, not an inset). The fan's
        // viewport-unit reservations (main's index.css, ported in gameLayout.ts)
        // are relative to the true window, same as the CSS vw/vh they replace.
        viewportWidth: window.innerWidth, viewportHeight: window.innerHeight,
      };
      setSizes((prev) => (Object.keys(next) as (keyof typeof next)[]).every((key) => prev[key] === next[key]) ? prev : next);
    };
    const stop = observeViewportSize(measure);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    for (const el of [frame, rail, piles, bar, reference]) if (el) observer?.observe(el);
    // Moving the bar widget restyles it without resizing anything.
    const moved = new MutationObserver(measure);
    if (bar) moved.observe(bar, { subtree: true, childList: true, attributes: true, attributeFilter: ["style", "data-player-bar-layout"] });
    return () => { stop(); observer?.disconnect(); moved.disconnect(); };
  }, [mobile, compact]);

  const [held, setHeld] = useState({ reach: 0, count: 0, width: 0, height: 0 });
  // A different column (rotation, log, edit toolbar) has a different origin
  // and card budget. Never carry a tall portrait reservation into landscape.
  const heldReach = sizes.width === held.width && sizes.height === held.height ? held.reach : 0;
  const [previousSideDock, setPreviousSideDock] = useState(false);
  // Start at the familiar floating anchor on a roomy desktop. If a card
  // would be hidden, reserve a column while that surface is present.
  // Releasing it just because that column cleared the card would oscillate.
  const floatingStack = !mobile && !compact && !split && sizes.width >= 1024 && !stackBlocker;
  useLayoutEffect(() => {
    setStackBlocker(null);
  }, [stackWidth, stackSide, sizes.width, sizes.height, split, stackOffset, hand.count]);
  useLayoutEffect(() => {
    if (!stackWidth) return;
    const board = battlefield.current;
    const frame = root.current;
    const widget = frame?.querySelector<HTMLElement>('[data-flex-zone="stackPanel"]');
    if (!frame || !board || !widget || stackOffset?.dx || stackOffset?.dy) return;
    const actionDock = frame.querySelector("[data-action-dock]");
    if (stackBlocker) {
      const { element, panel } = stackBlocker;
      // The hand can finish an exit between the collision and observer
      // setup. Compare against the original floating panel, including on
      // the first delivery, never the newly docked panel or a later size.
      const fanBlocked = element.matches("[data-hand-lift]");
      const mover = element.closest(MOVABLE_CHROME);
      const hud = element.closest('[data-flex-zone="playerHud"]');
      const release = () => {
        if (widget.hasAttribute("data-widget-dragging") || !frame.contains(element)) {
          // Switch to the floating anchor while the drag can still
          // compensate the change, before persisting the final offset.
          setStackBlocker(null);
        } else if (hud && !Array.from(hud.querySelectorAll(HUD_SURFACES)).some(part => overlapsPanel(part, panel))) {
          setStackBlocker(null);
        } else if (fanBlocked) {
          const fan = element.getBoundingClientRect();
          if (!fan.width || fan.right <= panel.left || fan.left >= panel.right) setStackBlocker(null);
        }
      };
      release();
      const removed = new MutationObserver(release);
      removed.observe(frame, { childList: true, subtree: true });
      removed.observe(widget, { attributes: true, attributeFilter: ["data-widget-dragging"] });
      if (hud) removed.observe(hud, { attributes: true, subtree: true, attributeFilter: ["data-placement"] });
      // Docking can itself reposition a widget. Only a fresh movement
      // of its wrapper should release a previously reserved column.
      const movement = new MutationObserver(() => {
        if (hud) release();
        else if (!overlapsPanel(element, panel)) setStackBlocker(null);
      });
      if (mover) movement.observe(mover, { attributes: true, attributeFilter: ["style"] });
      const scrolled = (event: Event) => {
        if (!(event.target instanceof Element) || !event.target.contains(element)) return;
        if (event.target === actionDock) {
          if (!overlapsPanel(element, panel)) setStackBlocker(null);
          return;
        }
        const visible = visibleRect(element);
        if (!visible.width || !visible.height) setStackBlocker(null);
      };
      board.addEventListener("scroll", scrolled, true);
      actionDock?.addEventListener("scroll", scrolled);
      // AnimatePresence keeps departing cards in the fan after the count
      // changes. Retry when their boxes actually leave the hand.
      const fanResize = fanBlocked && typeof ResizeObserver !== "undefined" ? new ResizeObserver(release) : null;
      fanResize?.observe(element);
      return () => {
        removed.disconnect();
        movement.disconnect();
        fanResize?.disconnect();
        board.removeEventListener("scroll", scrolled, true);
        actionDock?.removeEventListener("scroll", scrolled);
      };
    }
    if (!floatingStack) return;
    const check = () => {
      if (widget.hasAttribute("data-widget-dragging")) return;
      // The wrapper is stationary while the panel inside slides in.
      const p = stackFootprint(widget);
      if (!p.width || !p.height) return;
      for (const card of frame.querySelectorAll(
        "[data-permanent-card], [data-command-dock], [data-zone-summary], [data-hand-lift], " +
        HUD_SURFACES + `, [data-flex-zone="actionRail"] :is(${RAIL_PARTS})`,
      )) {
        // Fit the desktop HUD to the tab directly. Reserving a column
        // for the contact would undo itself as soon as the HUD moved.
        if (tabOnly && card.closest("[data-player-bar-slot]")) continue;
        if (overlapsPanel(card, p)) {
          setStackBlocker({ element: card, panel: p });
          break;
        }
      }
    };
    // The rail reserve runs on the next layout frame. Do not commit a
    // fallback based on a card's temporary position during that pass.
    let pending = 0;
    const schedule = () => {
      pending ||= requestAnimationFrame(() => {
        pending = requestAnimationFrame(() => {
          pending = 0;
          check();
        });
      });
    };
    schedule();
    const resize = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
    resize?.observe(widget);
    resize?.observe(board);
    const fan = frame.querySelector("[data-hand-lift]");
    if (fan) resize?.observe(fan);
    const updates = new MutationObserver(schedule);
    updates.observe(board, { childList: true, subtree: true });
    // The desktop player bar is outside the battlefield. Motion writes
    // its translation on the widget, without a resize or child mutation.
    for (const mover of frame.querySelectorAll(MOVABLE_CHROME)) {
      updates.observe(mover, { attributes: true, attributeFilter: ["style"] });
      const side = mover.querySelector("[data-player-hud-side-controls]");
      if (side) {
        resize?.observe(side);
        updates.observe(side, { attributes: true, attributeFilter: ["data-placement"] });
      }
    }
    updates.observe(widget, { attributes: true, attributeFilter: ["data-widget-dragging"] });
    board.addEventListener("scroll", schedule, true);
    actionDock?.addEventListener("scroll", schedule);
    return () => {
      resize?.disconnect();
      updates.disconnect();
      cancelAnimationFrame(pending);
      board.removeEventListener("scroll", schedule, true);
      actionDock?.removeEventListener("scroll", schedule);
    };
  }, [floatingStack, tabOnly, stackBlocker, stackWidth, stackSide, stackOffset, hand.count]);
  const plan = useMemo(() => resolveGameLayout({
    ...sizes, bands, split, mobile, compact, railScale, stackSide, stackWidth: floatingStack ? 0 : stackWidth, hand, heldReach, previousSideDock, railDocked,
    piles: { width: sizes.pileWidth, height: sizes.pileHeight }, pileScale, railOffset: placedRail,
  }), [sizes, bands, split, mobile, compact, railScale, stackSide, stackWidth, floatingStack, hand, heldReach, previousSideDock, pileScale, railDocked, placedRail]);
  // AnimatePresence keeps departing cards in the DOM. Grow immediately, but
  // release the old envelope only once the lift/layout/exit tween has settled.
  useLayoutEffect(() => {
    const next = { reach: plan.fanReach, count: hand.count, width: sizes.width, height: sizes.height };
    if (next.reach >= heldReach) {
      if (next.reach !== held.reach || next.count !== held.count || next.width !== held.width || next.height !== held.height) {
        setHeld(next);
      }
      return;
    }
    const lastIndex = Math.max(0, held.count - 1, hand.count - 1);
    const settleMs = 1000 * (HAND_TWEEN_SECONDS + lastIndex * HAND_STAGGER_SECONDS);
    const timer = window.setTimeout(() => setHeld(next), settleMs);
    return () => window.clearTimeout(timer);
  }, [plan.fanReach, heldReach, held, hand.count, sizes.width, sizes.height]);
  useLayoutEffect(() => setPreviousSideDock(plan.sideDock), [plan.sideDock]);
  const reservedStackSide = (tabOnly || !floatingStack) && !mobile && !compact && !split && stackWidth > 0
    && !stackOffset?.dx && !stackOffset?.dy && plan.stack.y === 0 ? stackSide : undefined;
  return { root, battlefield, plan, setHand, setStackWidth, floatingStack, reservedStackSide };
}

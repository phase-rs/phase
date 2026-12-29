import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

import { canRestoreBoardFocus } from "../ui/FocusScope.tsx";
import { tabbableElements, tabStopAfter } from "../ui/focusTarget.ts";

/** The element Tab reaches after `anchor` in the page's tab order, outside any open menu. */
function tabbableAfter(anchor: HTMLElement): HTMLElement | undefined {
  return tabStopAfter(anchor, tabbableElements(document.body), (element) => Boolean(element.closest('[role="menu"]')));
}

const MENU_GAP_PX = 4;
const MENU_VIEWPORT_PADDING_PX = 8;
const OPEN_UP_THRESHOLD_PX = 200;

/** Stops Enter/Space from reaching the global game shortcuts. */
function keepActivationKeys(event: ReactKeyboardEvent<HTMLElement>): void {
  if (event.key === "Enter" || event.key === " " || event.key === "Spacebar") {
    event.stopPropagation();
  }
}

interface PopoverMenuStyle {
  top: number | "auto";
  bottom: number | "auto";
  left: number;
  width: number;
  maxHeight: number;
  contentScale: number;
  /** Where the menu grows from: the trigger's centre, on the edge facing it. */
  origin: string;
}

interface PopoverMenuTriggerArgs {
  /** Attach to the trigger element — drives positioning + Escape refocus. */
  ref: RefObject<HTMLButtonElement | null>;
  open: boolean;
  /** Toggle the menu; stops propagation so a card/list-row click doesn't fire. */
  toggle: (event: Pick<MouseEvent, "stopPropagation">) => void;
}

interface PopoverMenuProps {
  ariaLabel: string;
  /** The default menu preserves existing action-menu semantics. */
  variant?: "menu" | "dialog";
  /** Keep activation of the default trigger and of focused board-menu options
   *  out of global game shortcuts, and keep an open menu's Escape to closing
   *  it. A `renderTrigger` element handles its own activation keys. */
  ownsActivationKeys?: boolean;
  /** Ignore Escape from outside the panel, its trigger, and surfaces owned via `isInsidePress`. */
  escapeFromInsideOnly?: boolean;
  /** Menu panel width in px — the menu is wider than the kebab trigger. */
  menuWidthPx?: number;
  /** Match HUD zoom / widget scale when portaling out of the trigger's tree. */
  matchTriggerScale?: boolean;
  /** Override the viewport layer for the portaled panel. */
  panelLayerClassName?: string;
  /** Extra classes on the default kebab trigger button (ignored when
   *  `renderTrigger` is supplied). */
  triggerClassName?: string;
  /** Given, the open panel closes once the trigger is no longer displayed, for a
   *  trigger that a layout change hides while leaving it mounted. If focus was
   *  in the panel or on the trigger, it moves to the element returned here. */
  focusWhenTriggerHidden?: (focused: Element) => HTMLElement | null;
  /** Custom trigger in place of the default kebab (⋯). The returned element
   *  MUST attach `ref` and call `toggle`. Used by the stack yield control to
   *  keep its labeled pill while reusing this portaled-popover authority. */
  renderTrigger?: (args: PopoverMenuTriggerArgs) => ReactNode;
  /** Notified when the menu opens/closes — e.g. to dismiss a hover preview
   *  that would otherwise sit behind the portaled menu. */
  onOpenChange?: (open: boolean) => void;
  /** While true the menu closes and stays closed — e.g. its host is leaving and has gone inert. */
  dismissed?: boolean;
  /** Close when the anchor moves or the trigger leaves view, using `returnFocus` if focus was inside. */
  dismissWhenClipped?: RefObject<HTMLElement | null>;
  /** Treat a press on an owned surface outside the panel (e.g. a nested portal) as an inside press. */
  isInsidePress?: (target: Element, panel: HTMLElement) => boolean;
  /** Keep the panel mounted for the stylesheet's fade (`--menu-exit-ms`) after closing.
   *  Opt-in for the docked bar's menus; by default the panel leaves at once so no copy
   *  of its live controls stays in the page. */
  fadeOnClose?: boolean;
  /** Where focus goes from the menu when the trigger cannot take it back (disconnected, inert,
   *  or the whole menu unmounting with focus inside). Without it focus falls to the page. */
  returnFocus?: () => void;
  /** Render the menu items; call `close` after an action runs. `focusTrigger`
   *  provides a stable return target before an action opens another surface. */
  children: (close: () => void, focusTrigger: () => void) => ReactNode;
}

/**
 * Kebab (⋯) trigger + portaled `role="menu"` popover with outside-click /
 * Escape dismissal and viewport-aware placement (flips above when it would
 * clip below). Shared by the per-deck and per-folder action menus so there is
 * one popover authority — `MenuSelect` is a single-select `listbox` whose menu
 * tracks its trigger width, which doesn't fit an icon-triggered action menu.
 */
export function PopoverMenu({
  ariaLabel,
  variant = "menu",
  ownsActivationKeys = false,
  escapeFromInsideOnly = false,
  focusWhenTriggerHidden,
  menuWidthPx = 224,
  matchTriggerScale = false,
  panelLayerClassName = "z-[120]",
  triggerClassName,
  renderTrigger,
  onOpenChange,
  dismissed = false,
  dismissWhenClipped,
  isInsidePress,
  fadeOnClose = false,
  returnFocus,
  children,
}: PopoverMenuProps) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const restoreFocusAfterCloseRef = useRef(false);
  // Set while Tab out of the menu's end is replayed on its trigger, so that replay is not
  // taken for a Tab into the menu.
  const advancingRef = useRef(false);
  const restoreFocusIfLostRef = useRef(false);
  const [style, setStyle] = useState<PopoverMenuStyle>({
    top: 0,
    bottom: "auto",
    left: 0,
    width: menuWidthPx,
    maxHeight: 320,
    contentScale: 1,
    origin: "100% 100%",
  });
  // On the docked strip a menu pops out of its trigger and folds back into it (scale + opacity, 150ms).
  const [closing, setClosing] = useState(false);
  const wasOpen = useRef(false);

  // Single authority for open transitions so `onOpenChange` fires on every
  // path (toggle, outside-click, Escape) — never as a bare `setOpen`.
  const changeOpen = useCallback(
    (next: boolean) => {
      setOpen(next);
      onOpenChange?.(next);
    },
    [onOpenChange],
  );
  const close = useCallback(() => {
    if (variant === "dialog") restoreFocusAfterCloseRef.current = true;
    changeOpen(false);
  }, [changeOpen, variant]);
  // An option closing the menu takes focus with it as it unmounts: focus inside the menu goes
  // back to the trigger, as Escape sends it, rather than falling to the page.
  const closeFromMenu = useCallback(() => {
    if (menuRef.current?.contains(document.activeElement)) restoreFocusIfLostRef.current = true;
    close();
  }, [close]);
  // The latest fallback, read by the effects below and by the unmount cleanup.
  const returnFocusRef = useRef(returnFocus);
  useLayoutEffect(() => {
    returnFocusRef.current = returnFocus;
  });
  const focusTrigger = useCallback(() => {
    const trigger = triggerRef.current;
    if (trigger?.isConnected && !trigger.closest("[inert]")) {
      trigger.focus();
      if (document.activeElement === trigger) return;
    }
    returnFocusRef.current?.();
  }, []);
  const toggle = useCallback(
    (event: Pick<MouseEvent, "stopPropagation">) => {
      event.stopPropagation();
      if (open) close();
      else if (!dismissed) changeOpen(true);
    },
    [changeOpen, close, dismissed, open],
  );

  // Dismissed while open: close, and if focus was in the menu, hand it back (to the trigger
  // when it can take it, else to the fallback) rather than letting it fall to the page.
  useLayoutEffect(() => {
    if (!dismissed || !open) return;
    const hadFocus = menuRef.current?.contains(document.activeElement) ?? false;
    restoreFocusAfterCloseRef.current = false;
    changeOpen(false);
    if (hadFocus) focusTrigger();
  }, [changeOpen, dismissed, focusTrigger, open]);

  // Record ownership before removing the portal, then let the new layout and any
  // arriving FocusScope commit before resolving the fallback.
  useLayoutEffect(() => () => {
    restoreFocusIfLostRef.current = menuRef.current?.contains(document.activeElement) ?? false;
  }, []);
  useEffect(() => () => {
    if (restoreFocusIfLostRef.current && canRestoreBoardFocus()) returnFocusRef.current?.();
  }, []);

  const position = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const contentScale = matchTriggerScale && trigger.offsetWidth > 0
      ? rect.width / trigger.offsetWidth
      : 1;
    const width = Math.min(
      menuWidthPx * contentScale,
      Math.max(0, window.innerWidth - MENU_VIEWPORT_PADDING_PX * 2),
    );
    const left = Math.max(
      MENU_VIEWPORT_PADDING_PX,
      Math.min(
        rect.right - width,
        window.innerWidth - width - MENU_VIEWPORT_PADDING_PX,
      ),
    );
    const spaceBelow = window.innerHeight - rect.bottom - MENU_GAP_PX - MENU_VIEWPORT_PADDING_PX;
    const spaceAbove = rect.top - MENU_GAP_PX - MENU_VIEWPORT_PADDING_PX;
    const openUp = spaceBelow < OPEN_UP_THRESHOLD_PX && spaceAbove > spaceBelow;
    setStyle({
      top: openUp ? "auto" : rect.bottom + MENU_GAP_PX,
      bottom: openUp ? window.innerHeight - rect.top + MENU_GAP_PX : "auto",
      left,
      width,
      maxHeight: Math.max(0, openUp ? spaceAbove : spaceBelow),
      contentScale,
      origin: `${Math.round(rect.left + rect.width / 2 - left)}px ${openUp ? "100%" : "0%"}`,
    });
  }, [matchTriggerScale, menuWidthPx]);

  useLayoutEffect(() => {
    if (open) position();
  }, [open, position]);

  useLayoutEffect(() => {
    if (open) {
      wasOpen.current = fadeOnClose;
      setClosing(false);
      return;
    }
    if (!wasOpen.current) return;
    wasOpen.current = false;
    if (!fadeOnClose) return;
    // The fade-out is the stylesheet's (`--menu-exit-ms`, 150 in the app, unset in a test DOM): with none, or with reduced
    // motion, the menu leaves at once, in the same pass as before.
    const exitMs = Number.parseFloat(window.getComputedStyle(document.documentElement).getPropertyValue("--menu-exit-ms"));
    if (!(exitMs > 0) || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    setClosing(true);
    const timer = window.setTimeout(() => setClosing(false), exitMs);
    return () => window.clearTimeout(timer);
  }, [fadeOnClose, open]);

  useLayoutEffect(() => {
    if (open && variant === "dialog") {
      menuRef.current?.focus();
      return;
    }
    if (!open && restoreFocusAfterCloseRef.current) {
      restoreFocusAfterCloseRef.current = false;
      restoreFocusIfLostRef.current = false;
      focusTrigger();
    }
    // Only where focus went down with the option: what the option opened (a confirmation,
    // say) may already have taken it.
    if (!open && restoreFocusIfLostRef.current) {
      restoreFocusIfLostRef.current = false;
      const active = document.activeElement;
      if (!active || active === document.body || !active.isConnected) focusTrigger();
    }
  }, [focusTrigger, open, variant]);

  const isInside = useCallback((target: EventTarget | null) => {
    if (!(target instanceof Node)) return false;
    const panel = menuRef.current;
    if (triggerRef.current?.contains(target) || panel?.contains(target)) return true;
    return Boolean(isInsidePress && panel && target instanceof Element && isInsidePress(target, panel));
  }, [isInsidePress]);
  const acceptsEscape = useCallback((target: EventTarget | null) =>
    !escapeFromInsideOnly || isInside(target), [escapeFromInsideOnly, isInside]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) close();
    };
    const closeOnEscape = () => {
      close();
      if (variant === "menu") focusTrigger();
    };
    // Captured for a game menu, so Escape closes it before the table can read it
    // as cancelling an auto-pass or a cast. Tab is left to bubble.
    const onEscapeFirst = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !acceptsEscape(event.target)) return;
      event.stopPropagation();
      closeOnEscape();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (acceptsEscape(event.target)) closeOnEscape();
        return;
      }
      if (event.key !== "Tab" || event.defaultPrevented || variant !== "menu" || advancingRef.current) return;
      // The menu is portaled to the end of the page, but in the tab order it sits right after
      // its trigger: Tab from the trigger goes to its first option, and Tab out of either end
      // closes it, Shift+Tab onto the trigger and Tab on to what follows the trigger.
      const trigger = triggerRef.current;
      const options = menuRef.current ? tabbableElements(menuRef.current) : [];
      const active = document.activeElement;
      if (active === trigger) {
        if (event.shiftKey || options.length === 0) return;
        event.preventDefault();
        options[0].focus();
        return;
      }
      if (!(active instanceof HTMLElement) || active !== (event.shiftKey ? options[0] : options.at(-1))) return;
      event.preventDefault();
      close();
      focusTrigger();
      if (event.shiftKey || document.activeElement !== trigger || !trigger) return;
      // Tab on from the trigger, as a Tab pressed there would go: its owner's own tab
      // handling first (the stack's bubble hands it to the next row), else document order.
      const onward = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
      advancingRef.current = true;
      try {
        trigger.dispatchEvent(onward);
      } finally {
        advancingRef.current = false;
      }
      if (!onward.defaultPrevented) tabbableAfter(trigger)?.focus();
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    if (ownsActivationKeys) window.addEventListener("keydown", onEscapeFirst, true);
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keydown", onEscapeFirst, true);
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, true);
    };
  }, [open, acceptsEscape, close, focusTrigger, isInside, ownsActivationKeys, position, variant]);

  useEffect(() => {
    const anchor = dismissWhenClipped?.current;
    const trigger = triggerRef.current;
    if (!open || !anchor || !trigger || typeof IntersectionObserver === "undefined") return;
    const dismiss = () => {
      if (menuRef.current?.contains(document.activeElement)) returnFocusRef.current?.();
      changeOpen(false);
    };
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => !entry.isIntersecting)) dismiss();
    });
    observer.observe(trigger);
    // A seat can move without crossing an intersection threshold.
    const start = anchor.getBoundingClientRect();
    const check = () => {
      const box = anchor.getBoundingClientRect();
      if (box.x !== start.x || box.y !== start.y) return dismiss();
      frame = requestAnimationFrame(check);
    };
    let frame = requestAnimationFrame(check);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [changeOpen, dismissWhenClipped, open]);

  // Observed sizes are delivered after layout settles, so an arrangement that
  // hides the trigger only in passing does not close the panel.
  useEffect(() => {
    const trigger = triggerRef.current;
    if (!open || !focusWhenTriggerHidden || !trigger || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      if (trigger.getClientRects().length > 0) return;
      const focused = document.activeElement;
      const next = focused && (focused === trigger || menuRef.current?.contains(focused))
        ? focusWhenTriggerHidden(focused)
        : null;
      close();
      next?.focus();
    });
    observer.observe(trigger);
    return () => observer.disconnect();
  }, [close, focusWhenTriggerHidden, open]);

  return (
    <>
      {renderTrigger ? (
        renderTrigger({ ref: triggerRef, open, toggle })
      ) : (
        <button
          ref={triggerRef}
          type="button"
          aria-haspopup={variant}
          aria-expanded={open}
          aria-label={ariaLabel}
          onClick={toggle}
          onKeyDown={ownsActivationKeys ? keepActivationKeys : undefined}
          className={
            triggerClassName ??
            "flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-black/35 text-gray-400 transition-colors hover:bg-white/15 hover:text-white"
          }
        >
          <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" className="h-4 w-4">
            <path d="M8 4a1.25 1.25 0 1 0 0-2.5A1.25 1.25 0 0 0 8 4Zm0 5.25a1.25 1.25 0 1 0 0-2.5 1.25 1.25 0 0 0 0 2.5ZM9.25 13.25a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0Z" />
          </svg>
        </button>
      )}

      {(open || closing) &&
        createPortal(
          <div
            key={open ? "open" : "closing"}
            ref={menuRef}
            data-popover-menu={ownsActivationKeys ? "owns-keys" : ""}
            data-state={open ? "open" : "closing"}
            // The fade-out shows a fresh copy of the menu: it takes no focus, no pointer and no accessibility tree entry (a
            // selected item's focus-on-mount would otherwise pull the keyboard back into a menu that is closing, and into nothing
            // when the copy leaves). Reopening during the fade swaps the key back, so the open copy's focus-on-mount runs again
            // as on a first open instead of reusing the inert copy's already-mounted items.
            inert={!open}
            aria-hidden={open ? undefined : true}
            role={variant}
            aria-label={ariaLabel}
            tabIndex={variant === "dialog" ? -1 : undefined}
            // Seal the whole pointer/click family so a menu interaction never
            // leaks through the React tree to whatever ancestor rendered this
            // menu. The portal escapes the DOM subtree, but React synthetic
            // events still bubble up the component tree — without this, a
            // pointerdown on an option reaches the host's handlers (e.g. a
            // card's long-press → card preview) even though the click alone
            // was already stopped. Bubble-phase only; the outside-click
            // dismissal listens in the capture phase, so it is unaffected.
            onPointerDown={(event) => event.stopPropagation()}
            onClick={(event) => event.stopPropagation()}
            onKeyDown={variant === "dialog" ? (event) => {
              const escape = event.key === "Escape";
              if (escape && !acceptsEscape(event.target)) return;
              // Keep dialog controls' native defaults without invoking game shortcuts.
              event.stopPropagation();
              if (escape) close();
            } : ownsActivationKeys ? keepActivationKeys : undefined}
            style={{
              top: style.top,
              bottom: style.bottom,
              left: style.left,
              width: style.width,
              maxHeight: style.maxHeight,
              transformOrigin: style.origin,
            }}
            className={`fixed ${panelLayerClassName} flex flex-col overflow-y-auto overscroll-contain rounded-xl border border-white/10 bg-[#0a0f1b]/98 py-1 shadow-xl backdrop-blur-md thin-scrollbar`}
          >
            {matchTriggerScale ? (
              <div className="shrink-0" style={{ zoom: style.contentScale }}>
                {children(closeFromMenu, focusTrigger)}
              </div>
            ) : children(closeFromMenu, focusTrigger)}
          </div>,
          document.body,
        )}
    </>
  );
}

/** Shared menu-item button styling for {@link PopoverMenu} children. */
export const popoverMenuItemClass =
  "flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-slate-200 transition-colors hover:bg-white/10 focus-visible:bg-white/10 focus-visible:outline-none";

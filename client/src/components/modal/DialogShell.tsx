import { motion, useDragControls, useIsPresent, useMotionValue, useReducedMotion } from "framer-motion";
import {
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { useTranslation } from "react-i18next";

import type { ObjectId } from "../../adapter/types.ts";
import { isAnswerPending } from "../../game/answerPending.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { usePanelEntrance } from "../../uiStyle/usePanelEntrance.ts";
import { FocusScope } from "../ui/FocusScope.tsx";
import { pressesOverHelp } from "../help/helpPresses.ts";
import { useOptionalDialogPeek, PromptDialogCtx } from "./dialogPeekContext.ts";
import { useIsNarrowViewport } from "./DialogHost.tsx";
import { PEEK_OPTION_CLEARANCE, PEEK_TAB_PLACEMENT, type PeekTabPlacement } from "./peekTabGeometry.ts";

interface DialogShellProps {
  eyebrow?: ReactNode;
  eyebrowClassName?: string;
  title: ReactNode;
  subtitle?: ReactNode;
  size?: "sm" | "md" | "lg";
  /** The dialog's body: the region that scrolls, between the pinned header
   * and footer, when the dialog is taller than the screen. */
  children: ReactNode;
  /** Pinned below the body, so it stays in view however tall the body grows.
   * The place for the dialog's actions. */
  footer?: ReactNode;
  onClose?: () => void;
  /** When set, hovering anywhere on the dialog card fires inspectObject for
   * the referenced game object. Use this for dialogs that represent a single
   * card subject (cast prompts, face choices, miracle reveal, etc.). */
  previewObjectId?: ObjectId;
  /**
   * Contain Tab/Shift+Tab inside this dialog with the shared `FocusScope`
   * authority, and restore focus to whatever had it when the dialog closes.
   * Off by default: only the ability chooser opts in, so every other dialog
   * keeps its existing (uncontained) keyboard behaviour.
   *
   * Containment releases while the dialog is peeked away, so Tab is never
   * trapped on content the player has deliberately hidden — the peek/restore
   * tabs stay reachable.
   */
  trapFocus?: boolean;
  /** First element the focus trap lands on (the chooser's first row). Read at
   * activation time, so it also re-focuses the dialog when peek is restored. */
  initialFocusRef?: RefObject<HTMLElement | null>;
  /** Where focus goes when the trap closes. Read at close time, so it can name
   * an opener that is still on screen and fall back when that opener is gone. */
  returnFocusRef?: RefObject<HTMLElement | null>;
}

// The overlay's gutter, which the card sits inside at rest; a drag by the
// header can still carry it into the gutter. Each side also clears that
// side's safe-area inset: under `viewport-fit=cover`, a landscape phone's
// notch or camera cutout sits inside the left or right inset, and a wide
// dialog would otherwise rest under it.
const OVERLAY_CLASS = [
  "fixed inset-0 z-50 flex py-2 lg:py-6",
  "pl-[max(env(safe-area-inset-left),0.5rem)] pr-[max(env(safe-area-inset-right),0.5rem)]",
  "lg:pl-[max(env(safe-area-inset-left),1rem)] lg:pr-[max(env(safe-area-inset-right),1rem)]",
].join(" ");

// Only a side tab needs a gutter beyond the cutout for its overhang.
const SIDE_PEEK_OVERLAY_CLASS = [
  "fixed inset-0 z-50 flex py-2 lg:py-6",
  "pl-[calc(env(safe-area-inset-left,0px)_+_0.5rem)] pr-[calc(env(safe-area-inset-right,0px)_+_0.5rem)]",
  "lg:pl-[calc(env(safe-area-inset-left,0px)_+_1rem)] lg:pr-[calc(env(safe-area-inset-right,0px)_+_1rem)]",
].join(" ");

const SIZE_CLASS: Record<NonNullable<DialogShellProps["size"]>, string> = {
  sm: "max-w-sm",
  md: "max-w-md",
  lg: "max-w-3xl",
};

// The card is a column that never outgrows the screen: the header and the
// `footer` slot stay pinned and only the body scrolls, so a tall dialog keeps
// its title and its footer in view. `100dvh` follows the mobile URL bar where
// `100vh` does not. The rem terms are the overlay's vertical padding, top plus
// bottom (`py-2`, `lg:py-6`), and the safe-area insets come off as well, so a
// card at its cap always fits inside the overlay.
//
// The card can scroll too, as a last resort: on a screen so short that the
// header and footer leave the body less than its one-row floor, the column
// overflows and the card scrolls it whole, footer included. The card also
// owns `overscroll-contain`, which stops a scroll that runs past the end of
// the body whenever the card itself scrolls, and on Chromium 144+ even when
// it has nothing to scroll. In game, the viewport lock keeps the board still
// regardless.
const CARD_CLASS = [
  "ui-panel relative z-10 flex w-full flex-col overflow-y-auto overflow-x-hidden overscroll-contain thin-scrollbar",
  "rounded-[16px] lg:rounded-[24px] border border-white/10 bg-[#0b1020]/96",
  "shadow-[0_28px_80px_rgba(0,0,0,0.42)] backdrop-blur-md",
  "max-h-[calc(100dvh_-_1rem_-_env(safe-area-inset-top)_-_env(safe-area-inset-bottom))]",
  "lg:max-h-[calc(100dvh_-_3rem_-_env(safe-area-inset-top)_-_env(safe-area-inset-bottom))]",
].join(" ");

// The scroll region between the pinned header and footer. `min-h-11` keeps it
// at least one tap target tall, however tall the header and footer grow.
// `relative` makes the body the containing block for an absolutely positioned
// child (an `sr-only` label, say), so the child scrolls with the body; with
// the card as its containing block, it would stretch the card's scroll range
// and let the pinned header and footer scroll away. `overflow-x-hidden` clips
// a wide child as the card does (`overflow-y-auto` alone turns x to `auto` and
// would grow a horizontal scrollbar). The body leaves `overscroll-contain` to
// the card: Chromium 144+ applies it even to a container with nothing left to
// scroll, so here it would stop a swipe on the body from reaching the card.
const BODY_CLASS = "relative min-h-11 flex-1 overflow-y-auto overflow-x-hidden thin-scrollbar";

export function DialogShell({
  eyebrow,
  eyebrowClassName,
  title,
  subtitle,
  size = "sm",
  children,
  footer,
  onClose,
  previewObjectId,
  trapFocus = false,
  initialFocusRef,
  returnFocusRef,
}: DialogShellProps) {
  const { t } = useTranslation("game");
  const titleId = useId();
  // False only while AnimatePresence is playing this dialog's exit: its own
  // caller already decided to unmount it, but the departing copy stays
  // interactive for the exit's duration unless retired here.
  const isPresent = useIsPresent();
  const peek = useOptionalDialogPeek();
  const isNarrow = useIsNarrowViewport();
  const reduceMotion = useReducedMotion();
  const effectPace = usePreferencesStore(
    (s) => s.animationSpeedMultiplier * s.pacingMultipliers.effects,
  );
  // Paces both the entrance and the exit: a hardcoded exit duration would let
  // the dialog animate out even with reduced motion or a zero pacing multiplier.
  const motionDuration = reduceMotion ? 0 : 0.2 * effectPace;
  const styleEntrance = usePanelEntrance(motionDuration);
  const inspectHoverProps = useInspectHoverProps();
  const resolvedEyebrow = eyebrow ?? t("dialogShell.eyebrow");
  const cardHoverProps =
    previewObjectId != null ? inspectHoverProps(previewObjectId) : undefined;

  // Drag-to-reposition: the dialog can sit over board content the player needs
  // to see (targets, the mana they're paying with). `dragListener={false}` +
  // `dragControls` mean a drag only begins from the header handle, so clicks on
  // body controls never start a drag. Constrained to the overlay so the card
  // can't be flung off-screen. Position resets on each open, whether that's a
  // fresh mount or a same-key reopen that interrupts the prior exit (see
  // `dragX`/`dragY` below).
  const dragControls = useDragControls();
  const constraintsRef = useRef<HTMLDivElement>(null);
  const startHeaderDrag = (event: ReactPointerEvent) => dragControls.start(event);
  // Explicit motion values (not Motion's internal drag x/y) so a reopen that
  // interrupts the prior exit can snap to centre before the first paint,
  // rather than animating from wherever the exit tween was cut off. The
  // `animate`/`exit`/`initial` props below still tween these declaratively;
  // this layout effect only overrides them, and only for that resurrection
  // case: jumping on every present-render (including the first) would also
  // fire on a fresh mount, where Motion seeds `y` from `initial.y: 10` and
  // then skips the entrance tween entirely once it sees the value already
  // sitting at the `animate` target (Motion treats a value that already
  // equals its target as nothing to animate) - losing the slide-in.
  const dragX = useMotionValue(0);
  const dragY = useMotionValue(0);
  const isPrompt = useContext(PromptDialogCtx);
  const wasPresentRef = useRef(isPresent);
  useLayoutEffect(() => {
    if (isPresent && wasPresentRef.current === false) {
      dragX.jump(0);
      dragY.jump(0);
    }
    wasPresentRef.current = isPresent;
  }, [isPresent, dragX, dragY]);
  // The wrapper (card + peek tab) is the focus container; the overlay is the
  // owner, so the backdrop cannot hold focus either.
  const dialogRef = useRef<HTMLDivElement>(null);
  // Release containment while peeked; restore focus to the first row on return.
  const focusTrapped = trapFocus && peek?.peeked !== true;

  // Esc-to-close: standard modal contract. Only attach when the dialog is
  // dismissable (consumers like ChoiceOverlay that omit `onClose` have a
  // different dismissal model and shouldn't intercept Escape).
  useEffect(() => {
    // Also gated on isPresent: once the exit starts, this shell is retired
    // (aria-hidden/inert/pointer-events-none below) and must not keep
    // answering Escape for a prompt the player can no longer see or reach.
    if (!onClose || !isPresent) return;
    const onKey = (e: KeyboardEvent) => {
      // A press made over the Help sheet is the sheet's, an auto-repeat of a held
      // press belongs to whatever took the press, and an answered prompt takes none.
      if (e.key !== "Escape" || e.repeat || pressesOverHelp.has(e) || (isPrompt && isAnswerPending())) return;
      onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, isPresent, isPrompt]);

  // While peeked the focus scope is off, so when the chooser goes away with the
  // Restore tab focused, nothing returns focus and it falls to the page. Every
  // way a chooser closes (Escape, the X, a choice, undo, the source leaving, a
  // store reset, a new prompt replacing it) unmounts this shell, so the handoff
  // lives here once: track whether the Restore tab holds focus, and on unmount
  // give focus to the return target unless the player has moved it elsewhere.
  const returnRef = useRef(returnFocusRef);
  returnRef.current = returnFocusRef;
  useEffect(() => {
    if (!trapFocus) return;
    let onRestore = false;
    const track = (e: FocusEvent) => {
      onRestore = e.target instanceof Element && e.target.closest("[data-peek-restore]") != null;
    };
    document.addEventListener("focusin", track);
    return () => {
      document.removeEventListener("focusin", track);
      if (!onRestore) return;
      const active = document.activeElement;
      const lost = active == null
        || active === document.body
        || !active.isConnected
        || active.closest("[data-peek-restore]") != null;
      if (lost) returnRef.current?.current?.focus();
    };
  }, [trapFocus]);

  // Wrapper class controls dialog width AND provides the positioning
  // context for the peek tab, which sits at the wrapper's right edge so
  // it stays attached to the card (which clips its own overflow). The wrapper
  // centres itself with auto margins: unlike `items-center`, they fall to zero
  // when the card is taller than the overlay, so an oversized card starts at
  // the top instead of spilling off both edges.
  const wrapperClass = ["relative z-10 m-auto w-full", SIZE_CLASS[size]].join(" ");

  // On a phone the narrow tab moves clear of the close button's 44px tap area,
  // which it sits under at `right-3`.
  const peekClearanceClass = onClose && isNarrow ? "touch-phone:right-[max(3.5rem,56px)]" : undefined;

  const overlayClass = peek && !isNarrow ? SIDE_PEEK_OVERLAY_CLASS : OVERLAY_CLASS;

  const overlay = (
    onKeyDown?: (event: ReactKeyboardEvent<HTMLElement>) => void,
  ) => (
    <motion.div
      ref={constraintsRef}
      className={isPresent ? overlayClass : `${overlayClass} pointer-events-none`}
      data-card-preview-dock="side"
      // Retired the instant the exit starts: the departing dialog is still
      // animating out, but can no longer be clicked, tabbed to, or submit a
      // stale choice against whatever prompt replaces it.
      aria-hidden={isPresent ? undefined : true}
      inert={!isPresent}
      initial={motionDuration > 0 ? { opacity: 0 } : false}
      animate={{ opacity: 1, transition: { duration: motionDuration } }}
      exit={{ opacity: 0 }}
      transition={{ duration: motionDuration }}
      onKeyDown={onKeyDown}
    >
      <div
        className="absolute inset-0 bg-black/60"
        onClick={onClose}
        aria-hidden="true"
      />

      <motion.div
        ref={dialogRef}
        className={wrapperClass}
        role="dialog"
        // Marks the focus-trapped chooser for the keyboard hook, which must
        // tell it from any other dialog (Preferences) on the page.
        data-trapped-dialog={trapFocus ? "" : undefined}
        aria-labelledby={titleId}
        // x/y are pinned to 0 on every entrance (including a same-key reopen
        // before the prior exit finished) because the header drag can leave
        // a nonzero offset on the shared motion value. This tweens them
        // declaratively on every "animate" phase, not just the first mount's
        // `initial` — but a reopen that interrupts an in-flight exit can
        // still paint one frame at the exit's current (nonzero) position
        // before the new tween starts. The `dragX`/`dragY` layout effect
        // above jumps the explicit motion values straight to 0 the instant
        // `isPresent` returns, so that first frame is already centred.
        initial={motionDuration > 0 ? { scale: 0.95, opacity: 0, x: 0, y: 10, ...styleEntrance.initial } : false}
        animate={{ scale: 1, opacity: 1, x: 0, y: 0, ...styleEntrance.animate, transition: { duration: motionDuration, ease: "easeOut", ...styleEntrance.transition } }}
        exit={{ scale: 0.95, opacity: 0, x: 0, y: 10 }}
        transition={{ duration: motionDuration, ease: "easeOut" }}
        style={{ x: dragX, y: dragY }}
        drag
        dragListener={false}
        dragControls={dragControls}
        dragMomentum={false}
        dragElastic={0.05}
        dragConstraints={constraintsRef}
      >
        <div
          {...cardHoverProps}
          className={CARD_CLASS}
          // Slid off-screen, the card's controls are unseen: `inert` removes
          // them from the tab order and from activation. The PeekTab is a
          // sibling of the card, so it stays reachable.
          inert={trapFocus && peek?.peeked === true}
        >
          <DialogHeader
            eyebrow={resolvedEyebrow}
            eyebrowClassName={eyebrowClassName}
            title={title}
            titleId={titleId}
            subtitle={subtitle}
            onHandlePointerDown={startHeaderDrag}
          />
          {onClose ? <CloseButton onClose={onClose} /> : null}
          <div className={BODY_CLASS}>{children}</div>
          {footer ? (
            <div className={`dialog-footer shrink-0 border-t border-white/5 px-3 py-3 lg:px-5 lg:py-4 ${peek ? PEEK_OPTION_CLEARANCE : ""}`}>
              {footer}
            </div>
          ) : null}
        </div>
        {peek ? (
          <PeekTab
            onClick={peek.togglePeek}
            direction={isNarrow ? "bottom" : "right"}
            placement="dialog"
            className={peekClearanceClass}
          />
        ) : null}
      </motion.div>
    </motion.div>
  );

  // Containment is opt-in: every other dialog keeps the exact tree it had
  // before, with no shared focus manager in its subtree.
  if (!trapFocus) return overlay();

  return (
    <FocusScope
      active={focusTrapped}
      containerRef={dialogRef}
      ownerRef={constraintsRef}
      initialFocusRef={initialFocusRef}
      returnFocusRef={returnFocusRef}
      onEscape={() => onClose?.()}
    >
      {({ onKeyDown }) => overlay(onKeyDown)}
    </FocusScope>
  );
}

interface DialogHeaderProps {
  eyebrow: ReactNode;
  eyebrowClassName?: string;
  title: ReactNode;
  titleId: string;
  subtitle?: ReactNode;
  /** When provided, the header acts as the dialog's drag handle: pointer-down
   * starts a drag via the shell's `dragControls`. Absent → static header. */
  onHandlePointerDown?: (event: ReactPointerEvent) => void;
}

export function DialogHeader({
  eyebrow,
  eyebrowClassName,
  title,
  titleId,
  subtitle,
  onHandlePointerDown,
}: DialogHeaderProps) {
  const eyebrowClass = [
    "text-[0.68rem] uppercase tracking-[0.22em]",
    eyebrowClassName ?? "text-slate-500",
  ].join(" ");

  // `touch-none` keeps a touch-drag on the handle from scrolling the page;
  // `cursor-grab` signals the affordance. Only applied when draggable.
  const handleClass = onHandlePointerDown
    ? "cursor-grab touch-none select-none active:cursor-grabbing"
    : "";

  return (
    <div
      onPointerDown={onHandlePointerDown}
      className={`dialog-header relative shrink-0 border-b border-white/10 px-3 py-3 lg:px-5 lg:py-5 ${handleClass}`}
    >
      <div className={eyebrowClass}>{eyebrow}</div>
      <h2 id={titleId} className="mt-1 text-base font-semibold text-white lg:text-xl">
        {title}
      </h2>
      {subtitle ? (
        <p className="mt-1 text-xs text-slate-400 lg:text-sm">{subtitle}</p>
      ) : null}
    </div>
  );
}

/**
 * Pill tab attached to the edge the dialog slides toward when peeked. The
 * pulsing glow signals "actionable affordance — click me to peek." Mirrors
 * `PeekRestoreTab`'s `direction` axis so the collapse cue points the same way
 * the modal exits: the right edge on wide viewports, the top-right corner on
 * narrow ones (where the dialog slides down rather than sideways).
 */
export function PeekTab({
  onClick,
  direction = "right",
  className,
  placement = "centred",
}: {
  onClick: () => void;
  direction?: "right" | "bottom";
  /** The phone's square tab can move clear of Close. */
  className?: string;
  /** The gutter the side tab hangs into beside its dialog. */
  placement?: PeekTabPlacement;
}) {
  const { t } = useTranslation("game");
  const shouldReduceMotion = useReducedMotion();

  // Wide viewports: glow biased toward the slide-off edge. Mobile top-corner
  // tab uses a centered pulse so the affordance reads symmetric on a square btn.
  const restingShadow =
    direction === "right"
      ? "0 18px 36px rgba(0,0,0,0.55), 14px 0 0 -8px rgba(34,211,238,0)"
      : "0 8px 20px rgba(0,0,0,0.45), 0 0 0 0 rgba(34,211,238,0)";
  const pulseShadow =
    direction === "right"
      ? "0 18px 36px rgba(0,0,0,0.55), 18px 0 36px rgba(34,211,238,0.65)"
      : "0 8px 20px rgba(0,0,0,0.45), 0 0 24px rgba(34,211,238,0.65)";

  const positionClass =
    direction === "right"
      ? `top-1/2 h-24 w-9 pointer-coarse:min-w-[36px] pointer-coarse:min-h-[44px] -translate-y-1/2 ${PEEK_TAB_PLACEMENT[placement]}`
      : // On a phone the tab is drawn as elsewhere, above the dialog's title. Its tap area
        // reaches down, so 44px of it stay on screen under a dialog at the screen's top.
        `right-3 top-1 h-9 w-9 -translate-y-1/3 touch-phone:before:!-top-px touch-phone:before:bottom-[min(-17px,calc(100%_-_43px))]! ${className ? "" : "touch-phone:right-[max(0.75rem,12px)]"}`;

  // The chevron points the way the modal exits: right as-is, down when rotated.
  const iconClass =
    direction === "right"
      ? "group-hover:translate-x-0.5"
      : "rotate-90 group-hover:translate-y-0.5";

  return (
    <motion.button
      type="button"
      onClick={onClick}
      aria-label={t("dialogShell.peekAria")}
      title={t("dialogShell.peekTitle")}
      animate={
        shouldReduceMotion
          ? undefined
          : { boxShadow: [restingShadow, pulseShadow, restingShadow] }
      }
      transition={
        shouldReduceMotion
          ? undefined
          : { duration: 2.4, repeat: Infinity, ease: "easeInOut" }
      }
      className={`${direction === "bottom" ? "phone-hit " : ""}group absolute z-20 flex items-center justify-center rounded-2xl border border-cyan-400/50 bg-[#0b1020]/96 text-cyan-200 backdrop-blur-md transition-colors hover:border-cyan-300 hover:bg-cyan-500/20 hover:text-white ${positionClass}${className ? ` ${className}` : ""}`}
    >
      <svg
        xmlns="http://www.w3.org/2000/svg"
        viewBox="0 0 20 20"
        fill="currentColor"
        className={`h-6 w-6 transition-transform ${iconClass}`}
      >
        <path
          fillRule="evenodd"
          d="M7.22 4.22a.75.75 0 0 1 1.06 0l5.25 5.25a.75.75 0 0 1 0 1.06l-5.25 5.25a.75.75 0 1 1-1.06-1.06L11.94 10 7.22 5.28a.75.75 0 0 1 0-1.06Z"
          clipRule="evenodd"
        />
      </svg>
    </motion.button>
  );
}

/** Backwards-compatible alias for ChoiceOverlay's existing import site. */
export const PeekButton = PeekTab;

/**
 * X close affordance in the dialog's top-right corner. Sits inside the card,
 * over the pinned header, so it stays in view while the body scrolls; z-20
 * rides above the gradient overlay but below the peek tab. Renders only when the
 * caller provides `onClose` — non-dismissable dialogs (ChoiceOverlay) don't
 * get one.
 */
function CloseButton({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation("game");
  return (
    <button
      type="button"
      onClick={onClose}
      aria-label={t("dialogShell.close")}
      title={t("dialogShell.closeTitle")}
      className="phone-hit absolute right-2 top-2 z-20 flex h-8 w-8 items-center justify-center rounded-full text-slate-400 touch-tablet:before:absolute touch-tablet:before:-left-1 touch-tablet:before:-top-2 touch-tablet:before:-right-2 touch-tablet:before:-bottom-1 touch-tablet:before:content-[''] transition hover:bg-white/10 hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/40 lg:right-3 lg:top-3"
    >
      <svg
        xmlns="http://www.w3.org/2000/svg"
        viewBox="0 0 20 20"
        fill="currentColor"
        className="h-4 w-4"
        aria-hidden
      >
        <path
          fillRule="evenodd"
          d="M4.28 4.22a.75.75 0 0 1 1.06 0L10 8.94l4.66-4.72a.75.75 0 1 1 1.06 1.06L11.06 10l4.66 4.72a.75.75 0 1 1-1.06 1.06L10 11.06l-4.66 4.72a.75.75 0 0 1-1.06-1.06L8.94 10 4.28 5.28a.75.75 0 0 1 0-1.06Z"
          clipRule="evenodd"
        />
      </svg>
    </button>
  );
}

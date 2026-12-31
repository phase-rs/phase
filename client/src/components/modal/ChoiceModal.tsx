import { type ReactNode, useId, useEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";

import type { CardType, ChoiceOutcomeTone, ObjectId } from "../../adapter/types.ts";
import { CONFIRM_ACTIVATION_GUARD_MS } from "../../constants/game.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { isFocusTargetAvailable } from "../ui/focusTarget.ts";
import { RichLabel } from "../mana/RichLabel.tsx";
import { CardTextboxPreview } from "./CardTextboxPreview.tsx";
import { useOptionalDialogPeek } from "./dialogPeekContext.ts";
import { DialogShell } from "./DialogShell.tsx";
import { PEEK_OPTION_CLEARANCE } from "./peekTabGeometry.ts";

export interface ChoiceStepView {
  label: ReactNode;
  state: "done" | "current" | "later";
}

export interface ChoiceOption {
  tone?: ChoiceOutcomeTone;
  id: string;
  label: ReactNode;
  /** Use the compact explanatory treatment when the label is the option's full content. */
  labelTone?: "primary" | "secondary";
  description?: string;
  /** Keep the primary label as the accessible name when a hint is present. */
  separateDescription?: boolean;
  /** Optional glyph rendered before the label (e.g. a loyalty badge). */
  icon?: ReactNode;
  /**
   * Rendered as a non-selectable row (e.g. an ability whose cost the player
   * can't pay right now).
   *
   * Uses `aria-disabled`, NOT the native `disabled` attribute: `description`
   * renders as a `<p>` INSIDE the `<button>`, so a native `disabled` would drop
   * the explanatory reason out of the tab order and out of interactive
   * screen-reader navigation — exactly for the users who need it. The no-op
   * `onClick` guard is the real selection guard.
   */
  disabled?: boolean;
}

/**
 * How a `ChoiceModal` arranges its body.
 *
 * - `stacked`: the card preview, the options and the footer in one column.
 * - `columns`: for a short landscape screen, a phone on its side. The card
 *   preview sits in a left column; the options, side by side, sit above the
 *   footer in a right column. The dialog widens to hold both, and the prompt
 *   comes out far shorter than stacked. It needs a preview to fill the left
 *   column, and stacks without one. While the card's art loads, the left
 *   column keeps its place (holding the hint on a touch screen), so the
 *   prompt does not collapse to stacked and back when the art arrives.
 *   Its height budget assumes the standard rules-text band; a taller band (a
 *   Saga's) makes the card column taller.
 */
export type ChoiceModalLayout = "stacked" | "columns";

/**
 * Each layout's dialog width and body classes. Both layouts share one element
 * tree, so a phone that turns with a prompt open keeps the prompt's nodes, and
 * with them focus and the preview's loaded image.
 */
const LAYOUT_STYLES = {
  stacked: {
    dialogSize: "sm",
    body: "",
    cardColumn: "px-3 pt-3 lg:px-5 lg:pt-4",
    actionColumn: "px-3 py-3 lg:px-5 lg:py-5",
    options: "flex flex-col gap-2",
    footer: "mt-3",
  },
  columns: {
    dialogSize: "lg",
    body: "grid grid-cols-2 gap-3 p-3 lg:px-5",
    cardColumn: "flex flex-col gap-1.5",
    actionColumn: "flex flex-col gap-3",
    options: "grid grid-cols-2 gap-2",
    footer: "",
  },
} as const satisfies Record<
  ChoiceModalLayout,
  {
    dialogSize: "sm" | "lg";
    body: string;
    cardColumn: string;
    actionColumn: string;
    options: string;
    footer: string;
  }
>;

interface ChoiceModalProps {
  header?: { sourceName?: string; steps?: ChoiceStepView[] };
  /** Focus this enabled row on open and peek restore, falling back to the first enabled row. */
  defaultOptionId?: string;
  title: ReactNode;
  subtitle?: ReactNode;
  options: ChoiceOption[];
  onChoose: (id: string) => void;
  onClose?: () => void;
  /** Card name to preview above the options. Omit to skip the preview. */
  previewCardName?: string;
  previewContent?: ReactNode;
  /** Card type info for the preview. The preview uses this to pick the right
   * rules-text band for non-standard frames (saga, planeswalker, battle, etc.). */
  previewCardTypes?: CardType;
  /** When provided alongside previewCardName, hovering the inline preview fires
   * inspectObject for the floating full-card view. */
  previewObjectId?: ObjectId;
  footer?: ReactNode;
  /** Defaults to `stacked`. */
  layout?: ChoiceModalLayout;
  /**
   * When > 0, pointer clicks/taps are ignored for this many ms after mount.
   * Pointer events identify touch even when its click count is zero. Keyboard
   * and assistive activation remain immediate; held Enter/Space is suppressed.
   * Close/Escape/backdrop dismissal is never delayed. 0 (default) leaves
   * pointer interaction unchanged.
   */
  pointerGuardMs?: number;
  /** Protect manual focus independently of initial focus and pointer deadlines. */
  suppressHeldKeyRepeat?: boolean;
  /**
   * Move keyboard focus to the first offered (non-disabled) option when the
   * modal mounts. Defaults to false: callers keep their own focus owner unless
   * the chooser is the prompt the player is already answering.
   *
   * Enabling this also enables held-key repeat suppression, so the Enter/Space
   * that opened the chooser cannot auto-repeat onto the newly focused row.
   * Every ability chooser autofocuses; this is independent of `pointerGuardMs`.
   */
  autoFocusFirstOption?: boolean;
  /**
   * Contain Tab/Shift+Tab inside the dialog (shared `FocusScope`) and restore
   * focus to the opener on close. The trap releases during peek and
   * returns to the landing row when the dialog is restored.
   */
  trapFocus?: boolean;
}

export function ChoiceModal({
  title,
  header,
  defaultOptionId,
  subtitle,
  options,
  onChoose,
  onClose,
  previewContent,
  previewCardName,
  previewCardTypes,
  previewObjectId,
  footer,
  layout = "stacked",
  pointerGuardMs = 0,
  autoFocusFirstOption = false,
  suppressHeldKeyRepeat,
  trapFocus = false,
}: ChoiceModalProps) {
  const { t } = useTranslation("game");
  // Guard state for the confirm step. `mountedAt` is per mount, so a caller that
  // keys the modal on the prompt's own identity (the ability chooser uses the
  // prompt sequence) resets the window for each new prompt.
  const mountedAt = useRef(performance.now());
  // Set to the `key` of an auto-repeating Enter/Space keydown that is still
  // held. Manual focus needs the same protection as automatic focus.
  const repeatKey = useRef<string | null>(null);
  // The key whose press last targeted an option (set on every Enter/Space
  // keydown). The click a keyboard press produces is judged against THIS key,
  // so a held Space cannot veto a fresh Enter.
  const activationKey = useRef<string | null>(null);
  // A press on another row can blur the focused default before the click.
  // Only the pressed row can clear its own pointer provenance on blur.
  const pointerActivation = useRef<HTMLButtonElement | null>(null);
  const releasePointerWatch = useRef<(() => void) | null>(null);
  // Focus trap landing target: the preferred enabled row, matching the handoff
  // below. Read by `FocusScope` when the trap activates (mount, and again when
  // a peeked dialog is restored).
  const preferred = options.findIndex((option) => option.id === defaultOptionId && !option.disabled);
  const landingIndex = preferred >= 0 ? preferred : options.findIndex((option) => !option.disabled);
  const autoFocus = defaultOptionId !== undefined || autoFocusFirstOption;
  const blockRepeat = suppressHeldKeyRepeat || autoFocus || pointerGuardMs > 0
    || options.some((option) => option.tone === "discards");
  const landingRef = useRef<HTMLButtonElement | null>(null);
  // FocusScope lands on the next animation frame. Preserve a move made
  // inside this dialog since the immediate handoff, including to its footer.
  const initialFocusRef = useMemo(
    () => ({
      get current(): HTMLElement | null {
        const landing = landingRef.current;
        const active = document.activeElement;
        return active instanceof HTMLElement && landing?.closest("[role=dialog]")?.contains(active)
          ? active
          : landing;
      },
    }),
    [],
  );
  // The focus handoff runs once per mount, so a later re-render (a store
  // update, say) never steals focus back from where the player moved it.
  const autoFocused = useRef(false);
  // A chooser that is peeked away is hidden and inert; a stray
  // activation (assistive tech, a host that ignores `inert`) must not commit.
  const peek = useOptionalDialogPeek();
  const hiddenByPeek = peek?.peeked === true;

  // The control that had focus when the chooser opened, kept for as long as the
  // prompt is up: the focus scope's own record of it is spent when a peek
  // releases the trap, and the restored scope would capture the Restore button.
  // Read during the first render, before the handoff below moves focus. Focus
  // inside another dialog is not an opener.
  const opener = useRef<HTMLElement | null | undefined>(undefined);
  if (opener.current === undefined) {
    const active = typeof document === "undefined" ? null : document.activeElement;
    opener.current =
      active instanceof HTMLElement
      && active !== document.body
      && active.closest("[role=dialog]") === null
        ? active
        : null;
  }
  // Resolved when the chooser closes: the opener while it is still on screen,
  // else the page's fallback (a drawer or viewer that closed as it opened this).
  const returnFocusRef = useMemo(
    () => ({
      get current(): HTMLElement | null {
        return isFocusTargetAvailable(opener.current)
          ? opener.current
          : document.querySelector<HTMLElement>("[data-focus-fallback]");
      },
    }),
    [],
  );

  // A press that ends away from its option sends no click, so its flag must not
  // outlive it and make a later assistive-technology click look like a pointer.
  useEffect(() => () => releasePointerWatch.current?.(), []);

  useEffect(() => {
    if (!autoFocus || autoFocused.current || landingIndex < 0) return;
    const landing = landingRef.current;
    if (!landing) return;
    if (document.activeElement !== landing) landing.focus();
    autoFocused.current = true;
  }, [autoFocus, landingIndex]);

  const ownerPrinting = useGameStore((s) =>
    previewObjectId == null ? undefined : s.gameState?.objects[previewObjectId]?.printing,
  );
  const ownerPrintedRef = useGameStore((s) =>
    previewObjectId == null ? undefined : s.gameState?.objects[previewObjectId]?.printed_ref,
  );

  const preview = previewContent ?? (previewCardName ? (
    <CardTextboxPreview
      cardName={previewCardName}
      cardTypes={previewCardTypes}
      ownerPrinting={ownerPrinting}
      ownerPrintedRef={ownerPrintedRef}
    />
  ) : null);
  const descriptionId = useId();
  const optionButtons = options.map((opt, index) => (
    <button
      key={opt.id}
      aria-label={opt.separateDescription && typeof opt.label === "string" ? opt.label : undefined}
      aria-describedby={opt.separateDescription && opt.description ? `${descriptionId}-${index}` : undefined}
      aria-disabled={opt.disabled || undefined}
      ref={index === landingIndex ? landingRef : undefined}
      onPointerDown={(event) => {
        // Only a primary press produces a click on release; a middle or right
        // press sends auxclick/contextmenu, so it must not leave the flag set.
        if (event.button !== 0) return;
        pointerActivation.current = event.currentTarget;
        releasePointerWatch.current?.();
        const row = event.currentTarget;
        const onRelease = (up: PointerEvent) => {
          releasePointerWatch.current?.();
          const bounds = row.getBoundingClientRect();
          const onRow =
            up.clientX >= bounds.left && up.clientX <= bounds.right
            && up.clientY >= bounds.top && up.clientY <= bounds.bottom;
          if (!onRow) pointerActivation.current = null;
        };
        window.addEventListener("pointerup", onRelease, true);
        releasePointerWatch.current = () => {
          window.removeEventListener("pointerup", onRelease, true);
          releasePointerWatch.current = null;
        };
      }}
      onPointerCancel={() => {
        pointerActivation.current = null;
        releasePointerWatch.current?.();
      }}
      // Losing focus means a held key's keyup will not land here; forget the
      // repeat so a later click is not misclassified.
      onBlur={(event) => {
        repeatKey.current = null;
        if (pointerActivation.current === event.currentTarget) pointerActivation.current = null;
      }}
      // Only a held Enter/Space may re-activate the option. Preventing its
      // auto-repeat keydown stops the browser's repeat click whenever the
      // chooser holds focus (every autofocused ability chooser, and a guarded
      // confirm step); an unrelated repeating key (e.g. holding `a`) leaves
      // activation untouched.
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          pointerActivation.current = null;
          activationKey.current = event.key;
        }
        if (
          blockRepeat && event.repeat
          && (event.key === "Enter" || event.key === " ")
        ) {
          event.preventDefault();
          repeatKey.current = event.key;
        }
      }}
      onKeyUp={(event) => {
        // Only the release of the held key ends repeat suppression; an
        // unrelated keyup must not re-enable the option under a held Enter.
        if (repeatKey.current !== null && event.key === repeatKey.current) {
          // A held Space activates on keyup; preventing it cancels that click.
          event.preventDefault();
          repeatKey.current = null;
        }
      }}
      onClick={(event) => {
        const pointerType = "pointerType" in event.nativeEvent
          ? event.nativeEvent.pointerType
          : undefined;
        // Keyboard clicks are PointerEvents too. Only a recognized pointer
        // type proves pointer input; user-event serializes an absent type as
        // "undefined", while browsers use an empty type for keyboard clicks.
        const fromPointer = pointerActivation.current === event.currentTarget
          || event.detail > 0
          || pointerType === "mouse"
          || pointerType === "touch"
          || pointerType === "pen";
        pointerActivation.current = null;
        if (opt.disabled || hiddenByPeek) return;
        // A pointer activation is independent of any held keyboard key.
        // Only the held key's own click is vetoed; another key's press is fresh.
        if (
          blockRepeat && repeatKey.current !== null
          && activationKey.current === repeatKey.current
          && !fromPointer
        ) {
          return;
        }
        const guardMs = opt.tone === "discards"
          ? Math.max(pointerGuardMs, CONFIRM_ACTIVATION_GUARD_MS)
          : pointerGuardMs;
        if (fromPointer && guardMs > 0 && performance.now() - mountedAt.current < guardMs) {
          return;
        }
        onChoose(opt.id);
      }}
      className={
        opt.disabled
          ? "min-h-11 cursor-not-allowed rounded-[16px] border border-white/8 bg-white/[0.02] px-4 py-3 text-left opacity-60"
          : `min-h-11 rounded-[16px] border px-4 py-3 text-left transition hover:ring-1 ${
            opt.tone === "safe"
              ? "border-cyan-300/60 bg-cyan-700 hover:bg-cyan-600 hover:ring-cyan-300"
              : opt.tone === "discards"
                ? "border-amber-400/50 bg-amber-500/15 hover:bg-amber-500/25 hover:ring-amber-400"
                : "border-white/8 bg-white/5 hover:bg-white/8 hover:ring-cyan-400/40"
          }`
      }
    >
      <span
        className={`flex items-center gap-2 ${opt.labelTone === "secondary" ? "text-xs font-normal text-slate-400" : "font-semibold text-white"}`}
      >
        {opt.icon && <span className="shrink-0">{opt.icon}</span>}
        {typeof opt.label === "string"
          ? <RichLabel text={opt.label} size={opt.labelTone === "secondary" ? "xs" : "sm"} />
          : <span className="min-w-0">{opt.label}</span>}
      </span>
      {opt.description && (
        <p id={opt.separateDescription ? `${descriptionId}-${index}` : undefined} className="mt-1 text-xs text-slate-400">
          <RichLabel text={opt.description} size="xs" />
        </p>
      )}
    </button>
  ));
  const resolvedLayout: ChoiceModalLayout =
    layout === "columns" && preview != null ? "columns" : "stacked";
  const styles = LAYOUT_STYLES[resolvedLayout];

  return (
    <DialogShell
      title={typeof title === "string" ? <RichLabel text={title} size="md" /> : title}
      subtitle={typeof subtitle === "string" ? <RichLabel text={subtitle} size="xs" /> : subtitle}
      size={styles.dialogSize}
      onClose={onClose}
      previewObjectId={previewObjectId}
      trapFocus={trapFocus}
      initialFocusRef={initialFocusRef}
      returnFocusRef={returnFocusRef}
    >
      {header && (
        <div className="space-y-1 px-3 pt-2 lg:px-5">
          {header.sourceName && <p className="text-sm font-semibold text-slate-300"><bdi>{header.sourceName}</bdi></p>}
          <ol className="flex flex-wrap gap-x-3 gap-y-1 text-xs">
            {header.steps?.map(({ label, state }, index) => (
              <li
                key={index}
                aria-current={state === "current" ? "step" : undefined}
                className={`max-w-full ${state === "current" ? "font-semibold text-cyan-200" : "text-slate-400"}`}
              >
                {state === "done" && <span aria-hidden="true">✓ </span>}
                {label}
              </li>
            ))}
          </ol>
        </div>
      )}
      <div className={`${styles.body} ${peek && resolvedLayout === "columns" ? `[--peek-min-extra:0px] ${PEEK_OPTION_CLEARANCE}` : ""}`}>
        {preview && (
          <div className={styles.cardColumn}>
            {preview}
            {/* Holding the card opens the full-card preview, which DialogShell
                wires through `previewObjectId`. A mouse previews on hover
                instead, so only a coarse pointer gets the hint. */}
            {resolvedLayout === "columns" && previewObjectId != null && (
              <p className="hidden text-center text-xs text-slate-400 pointer-coarse:block">
                {t("choiceModal.holdForFullCard")}
              </p>
            )}
          </div>
        )}
        <div className={`${styles.actionColumn} ${peek && resolvedLayout === "stacked" ? PEEK_OPTION_CLEARANCE : ""}`}>
          <div className={styles.options}>{optionButtons}</div>
          {footer && <div className={styles.footer}>{footer}</div>}
        </div>
      </div>
    </DialogShell>
  );
}

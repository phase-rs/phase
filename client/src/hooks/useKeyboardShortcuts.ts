import { useEffect, type KeyboardEvent as ReactKeyboardEvent } from "react";
import type { GameAction } from "../adapter/types";

import {
  canExportAuthoritativeState,
  isAuthorityRemote,
  useGameStore,
} from "../stores/gameStore";
import { effectivePriorityPassingMode, selectPriorityMode } from "../stores/effectivePriorityPassingMode";
import { holdsFullControl } from "../stores/preferencesStore";
import { useUiStore } from "../stores/uiStore";
import { isInFocusScope } from "../components/ui/FocusScope";
import { isAnswerPending } from "../game/answerPending";
import { actionsEqual, dispatchAction, dispatchActionRun, undoLastAction } from "../game/dispatch";
import { passOnce, pressTime } from "../game/passPress";
import { passPresses } from "../game/passPressState";
import { dispatchPassTurn } from "../game/passTurnRequest";
import { isPassWithheld } from "../viewmodel/passAdmission";
import { getCanActForWaitingState, getPlayerId } from "./usePlayerId";
import { isSpectatorModeNow } from "./useSpectatorMode";
import { useAltToggle } from "./useAltToggle";
import { useShiftHeld } from "./useShiftHeld";
import {
  copyGameStateDebugSnapshot,
  exportAuthoritativeGameStateZip,
} from "../services/gameStateExport";

/** Enter respects held controls and disabled priority controls. Other prompts keep their global shortcut routing. */
function passTurnButtonOff(inPriority: boolean): boolean {
  const button = document.querySelector<HTMLButtonElement>('[data-corner-press="endTurn"], [data-corner-press="passAll"]');
  return button !== null && (button.getAttribute("aria-disabled") === "true" || (inPriority && button.disabled));
}

function isActivationKey(key: string): boolean {
  return key === "Enter" || key === " " || key === "Spacebar";
}

function isActivationTarget(key: string, target: Element | null): boolean {
  if (target === null) return false;
  // Enter activates a focused link; Space only activates buttons (and role=button).
  const selector = key === "Enter" ? "button, a[href], [role=button]" : "button, [role=button]";
  return target.closest(selector) !== null;
}

// Whether a held key only types here, wherever the press began: Space in any
// text field, Enter only where it starts a new line. In a single-line field
// Enter submits, which takes a fresh press.
function keyTypesInto(key: string, target: Element): boolean {
  if (target.closest("textarea, [contenteditable]:not([contenteditable=false])") !== null) return true;
  return key !== "Enter" && target instanceof HTMLInputElement
    && !["button", "checkbox", "color", "file", "image", "radio", "range", "reset", "submit"].includes(target.type);
}

// Controls a key can press, and surfaces that own their keys: a held key from somewhere else stays off them.
function isPressable(target: Element): boolean {
  return target.closest("button, a[href], input, select, summary, [role=button]") !== null
    || target.closest("dialog, " + KEY_OWNED_SELECTOR) !== null
    || isInFocusScope(target);
}

/** One Enter or Space, from its first keydown to its keyup. */
interface HeldPress {
  /** Where it began. */
  readonly origin: Element | null;
  /** It began on a control while in keyboard mode. */
  readonly keyboard: boolean;
  /** It reached the game shortcuts, so its repeats may too. */
  game: boolean;
}

// Legacy/non-FocusScope dialogs and stack callouts that still own keyboard
// focus outside the FocusScope registry (role=dialog is retained for plain
// dialog surfaces and tests that do not mount FocusScope).
const KEY_OWNED_SELECTOR =
  "[role=dialog], [role=alertdialog], [data-stack-entry], [data-stack-callout]";

/**
 * Keeps Enter/Space on a control that stands in for a dialog but renders
 * outside it (e.g. a peek restore tab), so they activate the control instead of
 * also reaching the global game shortcuts. Every other key still propagates.
 */
export function keepActivationKeysLocal(event: ReactKeyboardEvent<HTMLElement>): void {
  if (isActivationKey(event.key)) event.stopPropagation();
}

/**
 * Registers global keyboard shortcuts for the game.
 * - ?: Open help and shortcuts
 * - Alt: Toggle parsed-abilities preview (shared via useAltToggle)
 * - Space: Pass priority / advance phase
 * - Enter: Toggle end-turn mode
 * - F: Toggle full control
 * - Z: Undo last unrevealed-info action
 * - T: Tap all untapped lands (when in ManaPayment)
 * - Escape: Cancel current action / cancel end-turn mode
 * - D: Copy game state JSON to clipboard (debug)
 * - Ctrl+D: Export game state JSON as a compressed ZIP (debug)
 * - `: Toggle debug panel
 * - K: Toggle Click Mode (games with Sandbox Tools available)
 * - Ctrl+Shift+L: Toggle Flex Layout edit mode
 * - Escape (in Flex Layout): Exit edit mode
 * - Triple-tap (touch): Toggle debug panel (iPad/mobile)
 */
export function useKeyboardShortcuts({
  sandboxToolsAvailable = false,
}: { sandboxToolsAvailable?: boolean } = {}): void {
  useAltToggle();
  useShiftHeld();

  // Triple-tap gesture for debug panel on touch devices (no keyboard)
  useEffect(() => {
    let tapCount = 0;
    let lastTap = 0;
    const TAP_WINDOW = 500; // ms between taps
    const REQUIRED_FINGERS = 3;

    const handler = (e: TouchEvent) => {
      if (e.touches.length !== REQUIRED_FINGERS) {
        tapCount = 0;
        return;
      }
      const now = Date.now();
      if (now - lastTap > TAP_WINDOW) tapCount = 0;
      tapCount++;
      lastTap = now;
      if (tapCount >= 2) {
        tapCount = 0;
        useUiStore.getState().toggleDebugPanel();
      }
    };

    window.addEventListener("touchstart", handler);
    return () => window.removeEventListener("touchstart", handler);
  }, []);

  useEffect(() => {
    // `e.code`s of presses an open dialog took: Space/Enter by the ability
    // chooser, Escape by the scheme viewer, the help sheet and FocusScope dialogs
    // (all recorded in capture), and by Flex Layout edit mode (recorded in
    // handler after it exits edit mode). The player may still be holding the key when the dialog
    // closes, so the key's auto-repeats must not fall through to the game
    // shortcuts. Cleared only by that key's keyup or by window blur.
    const suppressedKeys = new Set<string>();
    let mounted = true;
    let tapping = false;
    // Focus reached with Tab or an arrow key puts the player in keyboard mode:
    // Enter and Space on a focused control belong to that control until the
    // next pointer press leaves the mode. Known limit: a keyboard player's
    // scripted focus (a drawer focusing its first control) keeps the mode;
    // only a pointer press ends it.
    let navKeyDown = false;
    // A menu may focus its submenu control in a following frame, after the key
    // that opened it is released; a short grace keeps that focus keyboard-owned.
    let navKeyUpAt = -Infinity;
    let keyboardMode = false;
    // Every Enter/Space is recorded where it began, so that while it is held it
    // presses nothing else. Window blur does not clear a record: a keyup lost
    // while the window is unfocused must not free a still-held key.
    const heldPresses = new Map<string, HeldPress>();

    const handler = (e: KeyboardEvent) => {
      // Don't fire shortcuts when typing in input fields
      const target = e.target as HTMLElement;
      if (
        target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.tagName === "SELECT" ||
        target.isContentEditable
      ) {
        return;
      }

      const code = e.code || e.key;
      // Repeats of a press the game never took stay away from it. No
      // preventDefault: the control that took it decides what a repeat does.
      const press = isActivationKey(e.key) ? heldPresses.get(code) : undefined;
      if (e.repeat && press && !press.game) return;
      // Capture already cancelled any native activation of a held key.
      if (suppressedKeys.has(code)) return;

      // A dialog's answer is in flight: these keys reach no game shortcut. A
      // focused control still gets them, so Enter and Space are not recorded
      // as suppressed (that would cancel Space's click on release). Their
      // repeats are already held back; Escape's must be recorded.
      if ((e.key === "Escape" || isActivationKey(e.key)) && isAnswerPending()) {
        if (e.key === "Escape") suppressedKeys.add(code);
        return;
      }

      // Nested dialog/stack controls must not also invoke global game shortcuts. A stack
      // ability's callout is portaled to <body>, outside its entry, so it is named too.
      if (
        isActivationKey(e.key) &&
        target instanceof Element &&
        target.closest("[role=dialog], [data-stack-entry], [data-stack-callout]") !== null
      ) {
        return;
      }

      // In keyboard mode a control owns Enter and Space: they press it and nothing else.
      // The next pointer press leaves the mode, so the same keys keep passing after a
      // click, as before. A press keeps its owner until keyup: one the game took
      // stays the game's even if Tab turned the mode on while it was held.
      if (isActivationKey(e.key) && keyboardMode && !(e.repeat && press?.game)
        && isActivationTarget(e.key, target instanceof Element ? target : null)) {
        return;
      }

      const {
        gameState,
        waitingFor,
        gameMode,
        manaPaymentShortcutActions,
        adapter,
        gameSessionGeneration,
        pendingUndoId,
        viewerInteraction,
      } = useGameStore.getState();
      // CR 724.5: the engine publishes whether this viewer's CancelAutoPass
      // would withdraw a turn-boundary request (its own, or one it installed
      // for a seat it controls). The viewer's filtered `auto_pass` carries only
      // its own entry, so it cannot answer that for a controller.
      // That list covers turn-boundary requests only: the seat's own Resolve All
      // (`UntilStackEmpty`) is always its own to cancel, and with no interaction
      // published the seat's own entry answers, as before.
      const ownAutoPass = gameState?.auto_pass?.[getPlayerId()];
      const canCancelAutoPass = viewerInteraction
        ? (viewerInteraction.passTurnCancelSeats?.length ?? 0) > 0
          || ownAutoPass?.type === "UntilStackEmpty"
        : ownAutoPass != null;
      // `SetAutoPass` is not a preference action: the engine accepts it only
      // from an authorized submitter of the window. The viewer's interaction
      // carries that fact (`canSubmit` + `authorizedSubmitters`, as the pass
      // admission reads it); a viewer a controller replaced (CR 724.5) cannot
      // arm one, so Enter does nothing for it. With no interaction published
      // there is nothing to refuse on, and the engine decides as before.
      const mayArmPassTurn = viewerInteraction
        ? viewerInteraction.canSubmit && viewerInteraction.authorizedSubmitters.includes(getPlayerId())
        : true;
      const uiState = useUiStore.getState();

      // The contest overlay is modal and owns the activation keys (Space / Enter click
      // for the contest): they never pass priority or toggle auto-pass behind it.
      if (waitingFor?.type === "PhysicalContest" && (e.key === " " || e.key === "Enter")) return;
      // After the game there is no priority to pass and no auto-pass to toggle,
      // so Enter belongs to the focused control: the results screen's buttons,
      // View Board and Show Results, and the game menu's entries activate natively.
      if (waitingFor?.type === "GameOver" && e.key === "Enter") return;

      // An open ability chooser owns Space / Enter: the focused option button
      // must activate natively (a fresh press confirms the choice), so these
      // keys must neither pass priority nor toggle auto-pass behind it.
      // Escape still falls through to its own handling below. The capture-phase
      // recorder below already marks these keys, so this branch is the second
      // line of defence if that recorder is bypassed. A peeked chooser is slid
      // off-screen and owns nothing: the page behind it keeps its keys.
      if (
        uiState.pendingAbilityChoice != null
        && !uiState.abilityChoicePeeked
        && (e.key === " " || e.key === "Enter")
      ) {
        // Remember the physical key: if it is still down when the chooser
        // closes, its repeats must stay inert.
        suppressedKeys.add(e.code || e.key);
        return;
      }

      // Flex Layout edit mode owns Escape while active so it can't fall through
      // to game-action cancellation.
      if (uiState.flexEditMode && e.key === "Escape") {
        e.preventDefault();
        uiState.setFlexEditMode(false);
        // Remember the physical key: if it is still down now that edit mode has
        // exited, its repeats must stay inert.
        suppressedKeys.add(e.code || e.key);
        return;
      }

      // HelpSheet closes itself on Escape; the capture handler records the held key.
      if (uiState.helpSheetOpen) return;

      if (press && !e.repeat) press.game = true;

      switch (e.key) {
        case "?":
          e.preventDefault();
          uiState.setHelpSheetOpen(true);
          break;

        case " ":
          if (waitingFor?.type === "Priority" && getCanActForWaitingState()) {
            // Space stays claimed so it cannot activate a focused button instead.
            e.preventDefault();
            // Same one answer as the pass buttons: nothing is sent while the pass is withheld.
            // A held key passes once: it counts again after it has been let go.
            if (!e.repeat && !isPassWithheld(useGameStore.getState())) {
              const began = pressTime(e);
              if (began >= (passPresses.shown?.unlockedAt ?? -Infinity)) passOnce(began);
            }
          }
          break;

        case "Enter": {
          e.preventDefault();
          if (e.repeat || waitingFor?.type === "MulliganDecision" || waitingFor?.type === "OpeningHandBottomCards") break;
          // Toggle auto-pass: if the engine says a request can be cancelled,
          // cancel it; otherwise set an UntilTurnBoundary session ending at the
          // current turn's end.
          if (canCancelAutoPass) {
            void dispatchAction({ type: "CancelAutoPass" }).catch(() => undefined);
          } else if (mayArmPassTurn && !gameState?.derived?.auto_pass_refusal && !passTurnButtonOff(waitingFor?.type === "Priority")) {
            // The same engine answer as the Pass turn button, not the manual-pass one: a seat that already passed may
            // still arm its own auto-pass.
            void dispatchPassTurn();
          }
          break;
        }

        case "f":
        case "F":
          // Plain F only: Ctrl/Cmd+F is the browser's find in page.
          if (e.ctrlKey || e.metaKey || e.altKey) break;
          // The mode is saved per player: a spectator has no priority, no
          // control on screen, and no business rewriting the one they play with.
          if (isSpectatorModeNow()) break;
          e.preventDefault();
          // The selected priority mode is the single source: F flips between
          // Full Control and Standard (the engine is told through the sync).
          // From a live Auto-pass it goes to Full Control.
          selectPriorityMode(
            holdsFullControl(effectivePriorityPassingMode()) ? "Standard" : "FullControl",
          );
          break;

        case "z":
        case "Z":
          // Only plain Z (no Ctrl/Cmd modifier to avoid conflict with browser undo).
          // Suppressed in multiplayer: undoLastAction() already does nothing
          // in that mode, but gating the shortcut here also avoids swallowing
          // the keystroke.
          if (!e.ctrlKey && !e.metaKey && !isAuthorityRemote(gameMode)) {
            e.preventDefault();
            void undoLastAction();
          }
          break;

        case "t":
        case "T":
          if (waitingFor?.type === "ManaPayment") {
            e.preventDefault();
            // One run at a time, and never while an undo is pending: a held key
            // must not queue a second pass over the same offered payments.
            if (tapping || pendingUndoId != null) break;
            tapping = true;
            // One queue place for the whole run; each step re-reads the live offer. A
            // session, prompt or cast that moved on ends the run, and only an action
            // the engine still offers is submitted.
            const pending = [...manaPaymentShortcutActions];
            const next = (): GameAction | undefined => {
              const live = useGameStore.getState();
              if (!mounted || live.gameSessionGeneration !== gameSessionGeneration
                || live.pendingUndoId !== pendingUndoId || live.waitingFor?.type !== "ManaPayment"
                || live.waitingFor.data.player !== waitingFor.data.player
                || live.gameState?.pending_cast?.object_id !== gameState?.pending_cast?.object_id) return undefined;
              for (let action = pending.shift(); action; action = pending.shift()) {
                const offered = live.manaPaymentShortcutActions.find(candidate => actionsEqual(candidate, action));
                if (offered) return offered;
              }
              return undefined;
            };
            void dispatchActionRun(next).catch(() => {
              // dispatchActionRun reports engine failures.
            }).finally(() => { tapping = false; });
          }
          break;

        case "Escape": {
          e.preventDefault();
          // The same engine-published answer as Enter.
          if (canCancelAutoPass) {
            void dispatchAction({ type: "CancelAutoPass" }).catch(() => undefined);
          } else if (waitingFor?.type === "ManaPayment" && gameState?.allows_cancel_cast !== false) {
            dispatchAction({ type: "CancelCast" });
          } else if (waitingFor?.type === "TargetSelection") {
            dispatchAction({ type: "CancelCast" });
          } else if (waitingFor?.type === "TriggerTargetSelection") {
            const activeSlot =
              waitingFor.data.target_slots[waitingFor.data.selection.current_slot];
            if (activeSlot?.optional) {
              dispatchAction({ type: "ChooseTarget", data: { target: null } });
            }
          } else {
            uiState.clearSelectedCards();
          }
          break;
        }

        case "d":
        case "D":
          if (e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
            e.preventDefault();
            if (adapter?.exportPersistenceState && canExportAuthoritativeState(gameMode)) {
              exportAuthoritativeGameStateZip(adapter)
                .then((result) => {
                  if (result.kind === "failed") {
                    console.error("[Debug] Game state export failed");
                  } else if (result.kind === "requested") {
                    console.log(`[Debug] Game state export requested (${result.filename})`);
                  } else if (result.path) {
                    console.log(`[Debug] Game state exported to ${result.path}`);
                  } else {
                    console.log(`[Debug] Game state exported ${result.filename}`);
                  }
                })
                .catch((err) => console.error("[Debug] Failed to export:", err));
            }
          } else if (!e.ctrlKey && !e.metaKey) {
            e.preventDefault();
            if (gameState) {
              copyGameStateDebugSnapshot(gameState)
                .then(() => console.log("[Debug] Game state copied to clipboard"))
                .catch((err) => console.error("[Debug] Failed to copy:", err));
            }
          }
          break;

        case "`":
          e.preventDefault();
          uiState.toggleDebugPanel();
          break;

        case "k":
        case "K":
          // Plain K only: Ctrl/Cmd+K are browser shortcuts. Click Mode reroutes card
          // clicks to debug menus, so it is only offered where debug actions apply.
          if (sandboxToolsAvailable && !e.ctrlKey && !e.metaKey && !e.altKey) {
            e.preventDefault();
            uiState.toggleDebugInteractionMode();
          }
          break;

        case "l":
        case "L":
          if (e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey) {
            e.preventDefault();
            uiState.toggleFlexEditMode();
          }
          break;
      }
    };

    // Whether this auto-repeat must be kept from where it lands and from the game.
    const repeatMustNotReach = (key: string, code: string, target: Element | null): boolean => {
      if (target !== null && keyTypesInto(key, target)) return false;
      const press = heldPresses.get(code);
      // A press this hook never saw began nowhere here: it does nothing.
      if (!press || target === null) return true;
      // Where it began: Space activates on release and a ChoiceModal row needs
      // the repeat to cancel that; a keyboard Enter must not press twice.
      if (target === press.origin) return key === "Enter" && press.keyboard;
      // Elsewhere only the game's own press goes on repeating, over the board.
      return !press.game || isPressable(target);
    };

    // Capture held activation keys before native button activation.
    const captureHeldKeyHandler = (e: KeyboardEvent) => {
      const ui = useUiStore.getState();
      const target = e.target instanceof Element ? e.target : null;
      // The scheme viewer is read-only and its shell closes on Escape. While it
      // is visible it owns Escape, so closing it never also cancels a pending
      // cast or target pick behind it (the target picker is click-through, so
      // the viewer can be opened mid-cast). The help sheet owns Escape the same
      // way: its own window listener closes it, and it can be pressed from the
      // search box, which `handler` ignores. Decided in the capture phase:
      // those window listeners may run first and close the dialog. A peeked
      // viewer owns nothing. An open popover menu that owns its keys
      // closes on Escape and stops the event in capture, so its press is
      // recorded here before the menu leaves; other menus are not recorded here. A FocusScope
      // dialog (Settings, Troubleshooting) takes Escape in React and stops it
      // before the window bubble, so its press is remembered here: its repeats
      // outlive the dialog.
      if (
        e.key === "Escape"
        && ((ui.schemesDialogOpen && !ui.schemesDialogPeeked)
          || ui.helpSheetOpen
          || (target !== null && isInFocusScope(target))
          || document.querySelector('[data-popover-menu="owns-keys"][data-state="open"]') !== null)
      ) {
        suppressedKeys.add(e.code || e.key);
      }
      const heldCode = e.code || e.key;
      if (!e.repeat && isActivationKey(e.key)) {
        heldPresses.set(heldCode, {
          origin: target,
          keyboard: keyboardMode && isActivationTarget(e.key, target),
          game: false,
        });
      }
      // A chooser peeked off-screen is not in front of the player: it owns no
      // keys, so controls and dialogs on the visible page keep theirs.
      const choosing = ui.pendingAbilityChoice != null && !ui.abilityChoicePeeked;
      // Text fields keep their own Space/Enter, and the peek restore tab (which
      // renders beside the dialog, not inside it) must stay keyboard-activatable.
      const inChooser = target !== null && target.closest("[data-trapped-dialog]") !== null;
      // Any other dialog (Concede, Takeback, ...) keeps its own Enter/Space.
      const inDialog = target !== null && target.closest("dialog, [role=dialog]") !== null;
      const ownsActivationKeys = target !== null && (
        target.closest("[data-peek-restore]") !== null
        || target.matches("input, textarea, select")
        || (target instanceof HTMLElement && target.isContentEditable)
      );
      if (!ownsActivationKeys && (e.key === " " || e.key === "Enter" || e.key === "Spacebar")) {
        const key = e.code || e.key;
        if (suppressedKeys.has(key)) {
          // A press the chooser already took, still held. Beyond cancelling its
          // native activation, keep it from custom key handlers (the control
          // focus returns to may open the chooser again). Inside the open
          // chooser the repeat must still reach its own row handler.
          e.preventDefault();
          if (!(choosing && inChooser)) e.stopPropagation();
        } else if (choosing && (e.repeat || !inDialog)) {
          e.preventDefault();
        }
        if (choosing) suppressedKeys.add(key);
      }
      // In or out of the open chooser: its rows remember a repeat until their
      // own keyup, so a row the press did not begin on must never see one.
      if (e.repeat && isActivationKey(e.key) && repeatMustNotReach(e.key, heldCode, target)) {
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      if (!choosing || !inChooser) return;
      // FocusScope owns bubbling keys, but plain Z typed in the chooser must
      // still reach the existing undo authority (including its input and
      // remote-mode gates). Z anywhere else (Preferences, say) is not the
      // chooser's.
      if ((e.key === "z" || e.key === "Z") && !e.ctrlKey && !e.metaKey) {
        handler(e);
        if (e.defaultPrevented) e.stopPropagation();
      }
    };

    // A fresh Space must still click its option on keyup. If the chooser has
    // closed instead, cancel that release before it can click restored focus.
    // Capture also covers controls that stop bubbling.
    const keyupHandler = (e: KeyboardEvent) => {
      const code = e.code || e.key;
      const press = heldPresses.get(code);
      heldPresses.delete(code);
      // Released on a control it did not begin on: that release presses nothing.
      const target = e.target instanceof Element ? e.target : null;
      if (press && target && target !== press.origin && !keyTypesInto(e.key, target) && isPressable(target)) {
        e.preventDefault();
        e.stopPropagation();
      }
      if (suppressedKeys.delete(e.code || e.key)
        && useUiStore.getState().pendingAbilityChoice == null) {
        e.preventDefault();
      }
    };
    const blurHandler = () => {
      suppressedKeys.clear();
      navKeyDown = false;
      navKeyUpAt = -Infinity;
    };

    // Remember whether focus arrived via keyboard navigation so Enter/Space on
    // the resulting control can be left to it.
    const navKeyDownHandler = (e: KeyboardEvent) => {
      const isArrow =
        e.key === "ArrowUp" || e.key === "ArrowDown" || e.key === "ArrowLeft" || e.key === "ArrowRight";
      if (e.key !== "Tab" && !isArrow) return;
      const target = e.target instanceof Node ? e.target : null;
      // Navigation keys inside a dialog/scope/portaled list belong to it: if it
      // closes, its focus restoration must not inherit keyboard mode.
      if (
        isInFocusScope(target)
        || (target instanceof Element && target.closest(KEY_OWNED_SELECTOR) !== null)
      ) {
        return;
      }
      if (e.key === "Tab") {
        navKeyDown = true;
        return;
      }
      // Arrow keys inside a text field move the caret, not focus.
      if (target instanceof Element && target.closest("input, textarea, select, [contenteditable]:not([contenteditable=false])") != null) {
        return;
      }
      navKeyDown = true;
    };
    const navKeyUpHandler = (e: KeyboardEvent) => {
      if (e.key === "Tab" || e.key === "ArrowUp" || e.key === "ArrowDown" || e.key === "ArrowLeft" || e.key === "ArrowRight") {
        if (navKeyDown) navKeyUpAt = performance.now();
        navKeyDown = false;
      }
    };
    const focusInHandler = (e: FocusEvent) => {
      const viaKeyboard = navKeyDown || performance.now() - navKeyUpAt < 100;
      // Tab inside a dialog (or a stack entry/callout) must not turn keyboard mode on:
      // closing the dialog can script-focus a mouse-focused control back on the board.
      if (
        viaKeyboard
        && e.target instanceof Element
        && !isInFocusScope(e.target)
        && e.target.closest(KEY_OWNED_SELECTOR) === null
      ) {
        keyboardMode = true;
      }
      navKeyDown = false;
    };
    const pointerClearHandler = () => {
      keyboardMode = false;
      navKeyDown = false;
      navKeyUpAt = -Infinity;
    };

    window.addEventListener("keydown", captureHeldKeyHandler, true);
    window.addEventListener("keyup", keyupHandler, true);
    window.addEventListener("blur", blurHandler);
    window.addEventListener("keydown", navKeyDownHandler, true);
    window.addEventListener("keyup", navKeyUpHandler, true);
    window.addEventListener("focusin", focusInHandler, true);
    window.addEventListener("pointerdown", pointerClearHandler, true);
    window.addEventListener("mousedown", pointerClearHandler, true);
    window.addEventListener("touchstart", pointerClearHandler, true);
    window.addEventListener("keydown", handler);
    return () => {
      mounted = false;
      window.removeEventListener("keydown", captureHeldKeyHandler, true);
      window.removeEventListener("keydown", handler);
      window.removeEventListener("keyup", keyupHandler, true);
      window.removeEventListener("blur", blurHandler);
      window.removeEventListener("keydown", navKeyDownHandler, true);
      window.removeEventListener("keyup", navKeyUpHandler, true);
      window.removeEventListener("focusin", focusInHandler, true);
      window.removeEventListener("pointerdown", pointerClearHandler, true);
      window.removeEventListener("mousedown", pointerClearHandler, true);
      window.removeEventListener("touchstart", pointerClearHandler, true);
    };
  }, [sandboxToolsAvailable]);
}

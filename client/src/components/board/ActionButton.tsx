import { cloneElement, isValidElement, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent, type ReactElement, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { AttackTarget, GameAction, ObjectId, WaitingFor } from "../../adapter/types.ts";
import { resolveDeclareAttackersOwner, usePlayerId } from "../../hooks/usePlayerId.ts";
import { dispatchAction, dispatchResolveAll } from "../../game/dispatch.ts";
import {
  applyBlockClick,
  canSubmitBlockDraft,
  declarationKey,
  useBindBlockOffer,
  useBlockDraft,
} from "../../game/choiceDraft.ts";
import { drawPassWindow, passBoardLine, passOnce, passTurnWindowKey, passWindowKey, pressAnswersWindow, pressTime, showPassWindow } from "../../game/passPress.ts";
import { type DrawnPassWindow, passPresses, usePassPress } from "../../game/passPressState.ts";
import { dispatchPassTurn } from "../../game/passTurnRequest.ts";
import { effectivePriorityPassingMode, useEffectivePriorityPassingMode } from "../../stores/effectivePriorityPassingMode.ts";
import { isPassWithheld } from "../../viewmodel/passAdmission.ts";
import { usePriorityAttentionClass } from "../../hooks/usePriorityAttention.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { blockerAssignmentPairs, blockOfferIsSubmitting, useUiStore } from "../../stores/uiStore.ts";
import { buildAttacks, hasMultipleAttackTargets, getValidAttackTargets, getValidAttackTargetsByAttacker } from "../../utils/combat.ts";
import { useCornerLabelFit } from "./useCornerLabelFit.ts";
import { useCornerMotion } from "./useCornerMotion.ts";
import { useCornerPressGuard, wordsHidden } from "./useCornerPressGuard.ts";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { AttackTargetPicker } from "../controls/AttackTargetPicker.tsx";
import { ManaCostSymbols } from "../mana/ManaCostSymbols.tsx";

const PASS_BUTTON_SELECTOR = "[data-corner-pass-button]";
const canPressMain = (button: HTMLElement) =>
  !button.matches(':disabled, [aria-disabled="true"]') && !wordsHidden(button);

/**
 * The one way either blocker declaration (Confirm Blockers, or the second tap
 * of Block with None) leaves this component. The offer is marked as being sent
 * before the dispatch, on every transport, so a held drag ends, a new one and a
 * second send are refused, and a failed send can be retried.
 */
async function dispatchBlockers(assignments: [ObjectId, ObjectId][]): Promise<void> {
  // The offer as bound, not as shown: an Undo hides it while its declaration may still be out.
  const offer = useUiStore.getState().blockOffer;
  if (blockOfferIsSubmitting(offer)) return;
  if (offer) useUiStore.setState({ blockSubmissionOffer: offer });
  try {
    await dispatchAction({ type: "DeclareBlockers", data: { assignments } });
  } catch {
    // Dispatch reports the failure; the draft stays available to retry.
  } finally {
    if (useUiStore.getState().blockSubmissionOffer === offer) {
      useUiStore.setState({ blockSubmissionOffer: null });
    }
  }
}

type ActionButtonMode =
  | "combat-attackers"
  | "combat-blockers"
  | "priority-stack"
  | "priority-empty"
  | "hidden";

function getActionButtonMode(
  waitingFor: WaitingFor | null | undefined,
  stackLength: number,
  canAct: boolean,
): ActionButtonMode {
  if (!waitingFor || !canAct) return "hidden";

  if (waitingFor.type === "DeclareAttackers") {
    return "combat-attackers";
  }
  if (waitingFor.type === "DeclareBlockers") {
    return "combat-blockers";
  }
  if (waitingFor.type === "Priority") {
    return stackLength > 0 ? "priority-stack" : "priority-empty";
  }

  return "hidden";
}

// The corner's controls are solid buttons with no box around them: the main
// action, then a row of smaller ones. Their colours are local so the shared
// game-button tones stay as they are.
const CORNER_TONE = {
  resolve: "[--corner-idle-fill:var(--color-emerald-600)] [--corner-edge:color-mix(in_oklab,var(--color-emerald-300)_50%,transparent)] [--corner-idle-ink:#c2c2c2] bg-[#006b48] text-white hover:bg-[#006f4a]",
  step: "[--corner-idle-fill:var(--color-blue-600)] [--corner-edge:color-mix(in_oklab,var(--color-blue-300)_50%,transparent)] [--corner-idle-ink:#a4a4a4] bg-blue-600 text-white hover:bg-[#246ad6]",
  amber: "[--corner-idle-fill:var(--color-amber-600)] [--corner-edge:color-mix(in_oklab,var(--color-amber-200)_60%,transparent)] [--corner-idle-ink:#c4c4c4] bg-[#934a00] text-white hover:bg-[#8c5500]",
  secondary: "[--corner-idle-fill:var(--color-slate-700)] [--corner-edge:color-mix(in_oklab,white_20%,transparent)] [--corner-idle-ink:#858891] bg-slate-700 text-slate-50 hover:bg-slate-600",
  stop: "[--corner-idle-fill:var(--color-orange-600)] [--corner-edge:color-mix(in_oklab,var(--color-orange-200)_60%,transparent)] [--corner-idle-ink:#a3a3a3] bg-[#cf3f00] text-white hover:bg-[#c65100]",
} as const;

const CORNER_SIZE = {
  primary: "corner-action-primary",
  secondary: "corner-action-secondary-button",
} as const;

function cornerButtonClass(
  tone: keyof typeof CORNER_TONE,
  size: keyof typeof CORNER_SIZE,
  disabled: boolean,
  className = "",
): string {
  return `corner-action-button group relative inline-flex min-w-0 cursor-pointer items-center justify-center rounded-lg border border-solid border-(--corner-edge) px-1.5 text-center font-semibold [overflow-wrap:normal] transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/60 focus-visible:ring-inset ${CORNER_TONE[tone]} ${CORNER_SIZE[size]}${disabled ? " pointer-events-none" : ""}${className ? ` ${className}` : ""}`;
}

/**
 * A button's place in the panel, the action a press on it takes and what it shows: `useCornerMotion` moves and crossfades
 * by place and face, `useCornerPressGuard` tells actions apart.
 */
function corner(slot: "main" | "turn" | "all" | "note" | `offer-${string}`, press: string, label: string, tone: string) {
  return { "data-corner-slot": slot, "data-corner-press": press, "data-corner-face": `${tone} ${label}` };
}

function CornerLabel({ children }: { children: ReactNode }) {
  return <span data-corner-label="" className="corner-action-label">{children}</span>;
}

/** The main button's words and colour; "idle" while it says Waiting. */
type MainFace = "idle" | { label: string; tone: "step" | "resolve" | "amber" };

/** A button that stops acting keeps its look this long: a press the game answers in time changes nothing on it but a word. */
const STILL_MS = 250;
/** How long the last buttons stay, switched off, before the panel says it is waiting for someone. */
const WAITING_AFTER_MS = 1000;

/** The ms left of STILL_MS since `off` began, and 0 while it is not so; draws again when they are over. */
function useStillFor(off: boolean, generation: number): number {
  const since = useRef<{ generation: number; at: number } | null>(null);
  const [, expire] = useState(0);
  const now = performance.now();
  if (!off) since.current = null;
  else if (since.current?.generation !== generation) since.current = { generation, at: now };
  const left = since.current === null ? 0 : Math.max(0, STILL_MS - (now - since.current.at));
  useEffect(() => {
    if (left <= 0) return;
    const timer = window.setTimeout(() => expire((n) => n + 1), left);
    return () => window.clearTimeout(timer);
  }, [left, generation]);
  return left;
}

/** A button's children without its tooltip: a dimmed one shows none, and leaves none open. */
function withoutTooltip(children: ReactNode): ReactNode[] {
  return (Array.isArray(children) ? children : [children]).map((child) => (isValidElement(child) && child.type === GameplayTooltip ? null : child));
}

/**
 * The settled rows switched off: same words, same place. `open` names the presses that still act. A button in a `still`
 * slot takes nothing but keeps its look (`data-corner-still`); the others get the disabled look.
 * `aria-disabled` and not `disabled`, which would take the focus off a button used by keyboard: the next Enter would then end the turn.
 */
function disabledRows(node: ReactNode, open: (press: string) => boolean, still: (slot: string) => boolean): ReactNode {
  if (Array.isArray(node)) return node.map((child) => disabledRows(child, open, still));
  if (!isValidElement<Record<string, unknown>>(node)) return node;
  const props = node.props;
  if (node.type !== "button") {
    const children = props.children as ReactNode;
    if (children === undefined) return node;
    // Spread as JSX does, so the same children keep their places and none is asked for a key.
    return cloneElement(node as ReactElement<{ children?: ReactNode }>, {}, ...(Array.isArray(children) ? children : [children]).map((child) => disabledRows(child, open, still)));
  }
  if (props.disabled || open(String(props["data-corner-press"]))) return node;
  const keeps = still(String(props["data-corner-slot"]));
  // Off already: only a button that still looks lit has a change left to make.
  if (props["aria-disabled"] && (props["data-corner-still"] === undefined || keeps)) return node;
  if (keeps) return cloneElement(node, { "aria-disabled": true, "data-corner-still": "" });
  return cloneElement(node as ReactElement<Record<string, unknown>>, {
    "aria-disabled": true,
    "aria-describedby": undefined,
    "data-corner-still": undefined,
    // The motion fades between faces, so the disabled look comes and goes as gently as a new label does.
    "data-corner-face": `dim ${String(props["data-corner-face"]).split(" ").slice(1).join(" ")}`,
    className: `${String(props.className)} pointer-events-none`,
  }, ...withoutTooltip(props.children as ReactNode));
}

/**
 * The panel's rows, or the last settled ones while the game moves on (`pending`: a press on its way, or nothing to decide
 * while another player holds priority): off at once but looking as they did for STILL_MS, then dimmed, and only after
 * WAITING_AFTER_MS the rows that say so. The main button may have stopped acting before the rows did, so its look has its
 * own end (`mainStill`). While the player's own press still plays out (`own`) nobody is waited for: the rows stay however
 * long that takes, and the wait counts from its end; a window the game passes by itself (`passing`) asks this player for
 * nothing, so the wait for others goes on over it. Rows of a Pass turn or Resolve All (`run`) stay no longer than
 * STILL_MS once it is over: there is nothing left to stop. One press makes one change, to the next decision. Held rows take
 * no press, by pointer or keyboard (the panel drops their clicks). Read from refs during render so the very commit that
 * starts the wait already draws the settled rows: the panel never commits a brief state. After the player's own pass press
 * and until their next decision (`unanswered`) the rows are off whatever they show, and dim together, STILL_MS after it.
 */
function useSettledRows(rows: ReactNode, pending: boolean, own: boolean, run: string, open: (press: string) => boolean, mainStill: boolean, passing: boolean, unanswered: boolean, generation: number): { rows: ReactNode; holding: boolean; settledShown: boolean } {
  const settled = useRef<ReactNode>(null);
  const settledRun = useRef(run);
  const settledGeneration = useRef(generation);
  const waitingSince = useRef<number | null>(null);
  const [, expire] = useState(0);
  const now = performance.now();
  if (settledGeneration.current !== generation) {
    settledGeneration.current = generation;
    settled.current = null;
    settledRun.current = run;
    waitingSince.current = null;
  }
  if (!pending) {
    settled.current = rows;
    settledRun.current = run;
  }
  const still = useStillFor(pending, generation) > 0;
  const sincePress = useStillFor(unanswered, generation) > 0;
  waitingSince.current = own || (!pending && !passing) ? null : passing ? waitingSince.current : waitingSince.current ?? now;
  const waited = now - (waitingSince.current ?? now);
  const holding = pending && settled.current !== null && waited < WAITING_AFTER_MS && (still || settledRun.current === run);
  const left = holding && !own && !still ? WAITING_AFTER_MS - waited : 0;
  useEffect(() => {
    if (left <= 0) return;
    const timer = window.setTimeout(() => expire((n) => n + 1), left);
    return () => window.clearTimeout(timer);
  }, [left, generation]);
  const off = holding || unanswered;
  const lit = unanswered ? sincePress : still;
  return { rows: off ? disabledRows(holding ? settled.current : rows, open, (slot) => (slot === "main" ? mainStill : lit)) : rows, holding: off, settledShown: holding };
}

/**
 * The line over the action rail while a blocker waits for its attacker. The
 * player can move and scale the rail, so the line is placed from where the rail
 * is drawn: above it, below it when there is no room above, and pushed sideways
 * to stay on screen.
 */
function BlockPrompt({ text }: { text: string }) {
  const ref = useRef<HTMLDivElement>(null);
  // Moving or resizing the rail re-renders this, and the line is placed again.
  usePreferencesStore((s) => s.flexLayout);
  const place = useCallback(() => {
    const prompt = ref.current;
    const rail = prompt?.offsetParent;
    if (!prompt || !rail || !prompt.offsetWidth) return;
    Object.assign(prompt.style, { top: "", bottom: "", marginTop: "", maxWidth: "", transform: "" });
    // Screen pixels: the rail may be drawn scaled.
    const scale = prompt.getBoundingClientRect().width / prompt.offsetWidth;
    if (!scale) return;
    prompt.style.maxWidth = `${(window.innerWidth - 32) / scale}px`;
    // 12 is the `mb-3` gap to the rail.
    if (rail.getBoundingClientRect().top < prompt.getBoundingClientRect().height + 12 * scale) {
      Object.assign(prompt.style, { top: "100%", bottom: "auto", marginTop: "12px" });
    }
    const { left, right } = prompt.getBoundingClientRect();
    const shift = left < 0 ? 8 - left : right > window.innerWidth ? window.innerWidth - 8 - right : 0;
    if (shift) prompt.style.transform = `translateX(${shift / scale}px)`;
  }, []);
  // Every render, and once more a frame later: the rail settles its own offset after its children.
  useLayoutEffect(() => {
    place();
    const frame = requestAnimationFrame(place);
    return () => cancelAnimationFrame(frame);
  });
  useEffect(() => {
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [place]);
  // DraggableWidget moves the rail by its inline transform while it is dragged, which renders nothing here.
  useEffect(() => {
    const widget = ref.current?.closest("[data-flex-zone]");
    if (!widget) return;
    const observer = new MutationObserver(place);
    observer.observe(widget, { attributes: true, attributeFilter: ["style"] });
    return () => observer.disconnect();
  }, [place]);
  return (
    <div ref={ref} data-block-prompt="" className="pointer-events-none absolute bottom-full right-0 mb-3 w-max max-w-[calc(100vw-2rem)] rounded-[8px] border border-cyan-300/25 bg-cyan-950/95 px-4 py-2 text-sm font-medium text-cyan-100 shadow-lg">
      {text}
    </div>
  );
}

export function ActionButton() {
  const { t } = useTranslation("game");
  const panelRef = useRef<HTMLDivElement>(null);
  // Before the motion reads the new buttons, so it moves them as they will be drawn.
  useCornerLabelFit(panelRef);
  useCornerMotion(panelRef);
  const pressGuard = useCornerPressGuard();
  const pressBegan = useRef(0);
  const pointerBegan = useRef(0);
  const pointerOffer = useRef<string | null>(null);
  type PanelKey = "Enter" | " ";
  type KeyPress = { button: HTMLButtonElement; began: number; refused: boolean; offer: string | undefined };
  const keyPresses = useRef(new Map<PanelKey, KeyPress>());
  const keyClick = useRef<{ key: PanelKey; press: KeyPress } | null>(null);
  const clearKeys = useCallback(() => {
    keyPresses.current.clear();
    keyClick.current = null;
  }, []);
  useEffect(() => {
    window.addEventListener("blur", clearKeys);
    return () => window.removeEventListener("blur", clearKeys);
  }, [clearKeys]);
  const priorityTooltipId = useId();
  const resolveTooltipId = useId();
  const resolveAllTooltipId = useId();
  const passToEndTooltipId = useId();
  const playerId = usePlayerId();
  const stateDisplay = useStateDisplay();
  const { offer, assignments: blockerAssignments, canAct: canActForWaitingState } = useBlockDraft();
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const stackLength = useGameStore((s) => s.gameState?.stack.length ?? 0);
  // CR 724.5: the engine names the seats whose turn-boundary request this
  // viewer's CancelAutoPass would withdraw (null while no interaction is
  // published). The viewer's own `auto_pass` entry cannot say: a controlled seat
  // keeps an entry it cannot cancel, and a controller holds none for the seat
  // it controls.
  const cancelSeatCount = useGameStore((s) => s.viewerInteraction
    ? (s.viewerInteraction.passTurnCancelSeats?.length ?? 0)
    : null);
  // A Pass turn the engine holds for a response is a live priority window: the
  // real row stays, with Stop passing in it (PassPriority keeps the armed
  // request).
  const heldForResponse = useGameStore((s) => s.viewerInteraction?.passTurnResponseTo != null);

  const selectedAttackers = useUiStore((s) => s.selectedAttackers);
  const selectAllAttackers = useUiStore((s) => s.selectAllAttackers);
  const clearCombatSelection = useUiStore((s) => s.clearCombatSelection);
  const setCombatMode = useUiStore((s) => s.setCombatMode);
  const setCombatClickHandler = useUiStore((s) => s.setCombatClickHandler);
  const pendingBlocker = useUiStore((s) => (offer ? s.pendingBlocker : null));
  const setPendingBlocker = useUiStore((s) => s.setPendingBlocker);

  const blockerPairs = useMemo(
    () => blockerAssignmentPairs(blockerAssignments),
    [blockerAssignments],
  );

  const canCompanionToHand = useGameStore((s) =>
    s.legalActions.some((a) => a.type === "CompanionToHand"),
  );
  const reversibleManaAbilities = useGameStore((s) => s.gameState?.derived?.reversible_mana_abilities);

  // CR 116.2c: this ordered offer list is projected by the engine. Each action
  // already carries its engine-authored display name and cost, so the frontend
  // renders and dispatches it unchanged.
  const endContinuousEffectOffers = useGameStore(
    (s) => s.endContinuousEffectOffers,
  );

  // CR 117.4: the engine names where this pass leads; the client only formats
  // it, as the step the press goes to. Absent or `Unknown` reads as a plain pass. A pass the engine does
  // not offer disables the pass control. The secondary's `SetAutoPass` has its
  // own engine-published refusal.
  const destination = useGameStore((s) => s.gameState?.derived?.pass_destination);
  // CR 117.1 + CR 117.4: the engine publishes when the viewer's own Resolve
  // All run waits on their explicit pass at this window. It only decides that
  // Resolve is shown; `passWithheld` still decides whether it can be pressed.
  const stackRunPause = useGameStore((s) => s.gameState?.derived?.stack_run_pause);
  const passWithheld = useGameStore(isPassWithheld);
  const autoPassRefused = useGameStore((s) => s.gameState?.derived?.auto_pass_refusal != null);
  // On a turn that is not this side's the label names the submitted action, Pass Priority,
  // even when the published destination is a resolution or a step change: once all players
  // pass in succession the top of the stack resolves or, if the stack is empty, the step
  // ends, on any player's turn (CR 117.4). Whose turn it is comes from
  // the engine's published owner (a shared team's turn is every member's, CR 805.4a;
  // a controlled seat's turn is the controller's to play, CR 724.5). With no published
  // owner view the engine's destination still reads as published.
  const otherTurn = stateDisplay.turn === "theirs" || stateDisplay.turn === "none";
  const passLabel = otherTurn
    ? t("advance.passPriority")
    : destination?.type === "Step"
      ? t(`advance.goTo.${destination.data}`)
      : destination?.type === "NextTurn"
        ? t("advance.toNextTurn")
        : t("advance.passPriority");

  // A window the game passes by itself in a moment asks the player for nothing, so it does not light the main button, which
  // keeps the words it had; everything else in the panel is as in any window of this player's.
  const windowKey = useGameStore(passWindowKey);
  const priorityMode = useEffectivePriorityPassingMode();
  const turnWindowKey = useGameStore((s) => passTurnWindowKey(s, priorityMode));
  const drawnTurnWindow = useRef<DrawnPassWindow | null>(null);
  const automatic = usePassPress((s) => s.automaticWindow === null || s.automaticWindow === windowKey ? s.automatic : null);
  const awaitingPassDecision = automatic === null && canActForWaitingState && waitingFor?.type === "Priority";
  const passesItself = automatic === true && canActForWaitingState;
  // During the player's own Pass turn or Resolve All such a window offers nothing at all, only the stop.
  const mode = passesItself && stateDisplay.autoPass !== "none" ? "hidden" : getActionButtonMode(waitingFor, stackLength, canActForWaitingState);
  const attentionClass = usePriorityAttentionClass(canActForWaitingState);

  // Skip-confirm state for No Attacks / No Blocks
  const [skipArmed, setSkipArmed] = useState<"attackers" | "blockers" | null>(null);
  const skipTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Attacker IDs offered to this viewer for CR 508.1a ("Attack with All")
  // and per-creature selection alike. The engine publishes one scoped list
  // per living team member (CR 805.10b); the client looks up the decision
  // owner this viewer answers for — their own seat, or the controlled seat
  // on a controlled turn — and uses that list unchanged, never a local
  // controller filter (which breaks on a controlled turn and offers a
  // teammate the wrong head's creatures). Falls back to the holder-scoped
  // list, then the whole-team set, when no owner-scoped entry exists.
  const declaringOwnerId = useMemo(
    () => resolveDeclareAttackersOwner(gameState, playerId),
    [gameState, playerId],
  );
  const offeredAttackerIds = useMemo(() => {
    if (waitingFor?.type !== "DeclareAttackers") return [];
    const byOwner = waitingFor.data.valid_attacker_ids_by_owner;
    if (declaringOwnerId != null && byOwner != null) {
      const scoped = byOwner[String(declaringOwnerId)];
      if (scoped) return scoped;
    }
    return waitingFor.data.declarer_valid_attacker_ids ?? waitingFor.data.valid_attacker_ids ?? [];
  }, [waitingFor, declaringOwnerId]);

  // Attack target picker visibility (multiplayer)
  const [showTargetPicker, setShowTargetPicker] = useState(false);
  // The picker returns focus here on Cancel even when Safari's pointer
  // activation left the button unfocused.
  const confirmAttackersRef = useRef<HTMLButtonElement>(null);
  // The window closes with the attack buttons: when the attack is over, is no longer this player's
  // to declare, or belongs to another turn or game. Anything else that changes meanwhile (a new
  // token, an untapped creature, a departed opponent) leaves it open; the window itself drops a
  // target that is gone. The seat the prompt names is no sign of another attack: when it leaves,
  // a teammate takes over the same declaration (CR 805.10b).
  const gameSessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const boardLine = useGameStore(passBoardLine);
  const sending = usePassPress((s) => s.sending) === boardLine;
  const asked = usePassPress((s) => s.unanswered) === boardLine;
  const presenting = useAnimationStore((s) => s.animationNewState !== null);
  const attackTurn = mode === "combat-attackers" ? gameState?.turn_number : null;
  useLayoutEffect(() => setShowTargetPicker(false), [attackTurn, gameSessionGeneration]);
  // A chosen creature the engine no longer lists as a possible attacker leaves the selection: one that
  // left with a conceding owner (CR 800.4a) could otherwise be neither aimed nor deselected. The others
  // keep their targets.
  const listedAttackers = mode === "combat-attackers" && waitingFor?.type === "DeclareAttackers" ? offeredAttackerIds : null;
  useLayoutEffect(() => {
    if (!listedAttackers) return;
    const { selectedAttackers: selected, selectAllAttackers } = useUiStore.getState();
    const listed = selected.filter((id) => listedAttackers.includes(id));
    if (listed.length === selected.length) return;
    selectAllAttackers(listed);
    if (listed.length === 0) setShowTargetPicker(false);
  }, [listedAttackers]);
  const isMultiTarget = hasMultipleAttackTargets(gameState);
  const validAttackTargets = getValidAttackTargets(gameState);
  const validAttackTargetsByAttacker = getValidAttackTargetsByAttacker(gameState);

  // Reset skip-confirm when mode changes, or when the declaration decision it was armed
  // on is replaced (a restored, re-minted, or handed-off attacker/blocker prompt keeps the
  // mode but is a new decision, so the first tap must not carry over to it).
  const viewerInteraction = useGameStore((s) => s.viewerInteraction);
  const rewindCount = useGameStore((s) => s.rewindCount);
  const attackOfferKey = useMemo(
    () =>
      waitingFor?.type === "DeclareAttackers"
        ? declarationKey(waitingFor, gameSessionGeneration, viewerInteraction, rewindCount)
        : null,
    [waitingFor, gameSessionGeneration, viewerInteraction, rewindCount],
  );
  const blockOfferKey = offer?.key ?? null;
  useEffect(() => {
    setSkipArmed(null);
    if (skipTimerRef.current) {
      clearTimeout(skipTimerRef.current);
      skipTimerRef.current = null;
    }
  }, [mode, blockOfferKey, attackOfferKey]);

  // Set combat mode and register click handlers
  useEffect(() => {
    if (mode === "combat-attackers") {
      setCombatMode("attackers");
    } else if (mode === "combat-blockers") {
      setCombatMode("blockers");
    }
    return () => {
      if (mode === "combat-attackers" || mode === "combat-blockers") {
        clearCombatSelection();
      }
    };
  }, [mode, setCombatMode, clearCombatSelection]);

  // The offer binding owns the whole blocker draft lifecycle, the picked blocker
  // included: a different decision (another prompt, acting seat, engine
  // interaction id or rewind) starts empty, while an equal re-issue of the same
  // decision keeps the picked blocker and every staged edge.
  useBindBlockOffer(canActForWaitingState);

  // Blocker click handler
  const handleBlockerClick = useCallback(
    (objectId: ObjectId) => {
      // Selecting a blocker never clears its other assignments: one blocker can
      // be assigned to multiple attackers. A second click on an attacker toggles
      // only that pair, and only where the engine's rooms for the blocker allow
      // it (a removal never needs room). Without a live offer (the seat cannot
      // act, or an undo is pending) a click stages nothing.
      applyBlockClick(offer, objectId);
    },
    [offer],
  );

  useEffect(() => {
    if (mode === "combat-blockers") {
      setCombatClickHandler(handleBlockerClick);
    }
    return () => {
      if (mode === "combat-blockers") {
        setCombatClickHandler(null);
      }
    };
  }, [mode, handleBlockerClick, setCombatClickHandler]);

  // Reset pending blocker on mode change
  useEffect(() => {
    setPendingBlocker(null);
  }, [mode, setPendingBlocker]);

  // A failed multi-share completion clears every share and re-parks on the
  // first declarer; the engine attaches why so the recovery is explained.
  // Engine-authored content: rendered verbatim, never through t().
  const reopenedReason =
    waitingFor?.type === "DeclareAttackers"
      ? (waitingFor.data.reopened_reason ?? null)
      : null;

  // -- Handlers --

  function handleSkipConfirm(skipType: "attackers" | "blockers") {
    if (skipArmed === skipType) {
      // Second tap: dispatch
      if (skipTimerRef.current) {
        clearTimeout(skipTimerRef.current);
        skipTimerRef.current = null;
      }
      setSkipArmed(null);
      if (skipType === "attackers") {
        dispatchAction({ type: "DeclareAttackers", data: { attacks: [] } });
      } else {
        void dispatchBlockers([]);
      }
    } else {
      // First tap: arm
      setSkipArmed(skipType);
      skipTimerRef.current = setTimeout(() => {
        setSkipArmed(null);
        skipTimerRef.current = null;
      }, 1200);
    }
  }

  function handleConfirmAttackers() {
    if (isMultiTarget) {
      setShowTargetPicker(true);
      return;
    }
    const attacks = buildAttacks(
      selectedAttackers,
      validAttackTargetsByAttacker,
      validAttackTargets,
    );
    if (attacks == null) {
      // A present support map can authoritatively give a selected candidate no
      // selectable targets. Keep the complete selection in the picker rather
      // than silently sending a shortened declaration; only the engine decides
      // whether an eventual full declaration is accepted.
      setShowTargetPicker(true);
      return;
    }
    dispatchAction({
      type: "DeclareAttackers",
      data: { attacks },
    });
  }

  function handleTargetPickerConfirm(attacks: [ObjectId, AttackTarget][]) {
    setShowTargetPicker(false);
    dispatchAction({ type: "DeclareAttackers", data: { attacks } });
  }

  function handleConfirmBlockers() {
    if (!canSubmitBlockDraft(offer, blockerAssignments)) return;
    void dispatchBlockers(blockerPairs);
  }

  function handleClearAttackers() {
    // Reachable with the window moved aside: it goes too, or its Cancel would bring back its tab.
    setShowTargetPicker(false);
    clearCombatSelection();
    setCombatMode("attackers");
  }

  function handleClearBlockers() {
    // Drop the staged edges only: the bound offer and the click handler stay.
    useUiStore.setState({ blockerAssignments: new Map(), pendingBlocker: null });
  }

  // The one displayed decision model classifies the armed auto-pass. A
  // committed human authorization is visible and revocable; the AI's internal
  // recheck session is a decision policy, not a human-owned UI state, and
  // reads as no auto-pass.
  // A Pass turn the engine holds for a response is classified as an ordinary
  // priority window by the shared projection (`passTurnResponseTo`), so it
  // arrives here as no auto-pass and draws the real priority row, whose Stop
  // passing cancels it (PassPriority keeps the armed request).
  const isEndingTurn = stateDisplay.autoPass === "turnBoundary" || stateDisplay.autoPass === "myNextTurn";
  const isResolvingStack = stateDisplay.autoPass === "stackResolving";
  // A stack window offers Resolve, and, during the viewer's own run, only when
  // the engine says that run waits on the viewer's pass; the run's cancel
  // stays beside it.
  const showsStackResolve =
    (mode === "priority-stack" && !isResolvingStack) || stackRunPause != null;
  const canActDuringAutoPass =
    mode === "combat-attackers" || mode === "combat-blockers";
  // The cancel control follows the engine's answer; a viewer it cannot cancel
  // for (the controlled seat) keeps the status as a plain note, not a button.
  // Without a published interaction the viewer's own request decides, as before.
  const turnCancelOffered = cancelSeatCount === null ? isEndingTurn : cancelSeatCount > 0 && !heldForResponse;
  const showCancelButton = !canActDuringAutoPass && (isResolvingStack || turnCancelOffered);
  const showAutoPassNote = !canActDuringAutoPass && isEndingTurn && !turnCancelOffered && !isResolvingStack;

  const actionPending = useMultiplayerStore((s) => s.actionPending);
  const actionBlocked = actionPending;
  const idle = mode === "hidden" && !isEndingTurn;
  const blocked = idle || actionBlocked;
  const showIdle = idle && !isResolvingStack && !showsStackResolve && !showCancelButton;
  const showStackPanel = showsStackResolve || (showIdle && stackLength > 0);
  const showEmptyPanel =
    (mode === "priority-empty" && !isEndingTurn && !isResolvingStack) || (showIdle && !showStackPanel);
  const showPriorityPanel = showStackPanel || showEmptyPanel;
  // The main button asks for nothing: another player decides, or the game passes this window by itself.
  const selfPassing = showPriorityPanel && !idle && passesItself;
  const mainOff = showIdle || selfPassing || awaitingPassDecision;
  const primaryBlocked = (showStackPanel ? actionBlocked : blocked) || mainOff || passWithheld;
  const priorityLabel = showStackPanel && !otherTurn ? t("actionButton.resolve") : passLabel;
  // Each label keeps one colour: a plain pass is blue whether or not a stack waits.
  const priorityTone = otherTurn
    ? "step"
    : showStackPanel ? "resolve" : destination?.type === "NextTurn" ? "amber" : "step";
  // What the main button showed last, for a window that passes itself: "idle" once it said Waiting, null when it was not there.
  const lastMain = useRef<MainFace | null>(null);
  const hadLook = useRef<boolean | null>(null);
  const mainGeneration = useRef(gameSessionGeneration);
  const newGame = mainGeneration.current !== gameSessionGeneration;
  if (newGame) {
    mainGeneration.current = gameSessionGeneration;
    lastMain.current = null;
    hadLook.current = null;
  }
  const mainFace: MainFace = showIdle ? "idle" : (selfPassing || awaitingPassDecision) && lastMain.current !== null ? lastMain.current : { label: priorityLabel, tone: priorityTone };
  // Once the answer is playing on the board, the time spent presenting it is not a wait for another player.
  const presentingAnswer = asked && showIdle && presenting && lastMain.current !== "idle";
  const own = actionBlocked || sending || awaitingPassDecision || presentingAnswer;
  const mainStill = useStillFor(own || mainOff, gameSessionGeneration) > 0;
  // A window that passes itself may be over within a few milliseconds, so the button keeps the lit look it had; with none
  // to keep (it said Waiting, or was not there) it is dimmed at once. Decided when the button stops acting, and held to
  // until it acts again: `lastMain` has moved on by the next render.
  hadLook.current = own || mainOff ? hadLook.current ?? (lastMain.current !== null && lastMain.current !== "idle") : null;
  const mainLooksOff = primaryBlocked && !(selfPassing && mainStill && hadLook.current);
  const priorityDescriptionId = showStackPanel ? resolveTooltipId : priorityTooltipId;

  // The request ends when the current turn does, whoever's turn it is; a turn that is not yours is not yours to end, so there it reads Pass All.
  // The press guard tells the two apart: a press that began on End turn never passes the next player's turn.
  const passTurnLabel = otherTurn ? t("actionButton.passAll") : t("actionButton.endTurn");
  const passWordList = passTurnLabel.split(" ");
  const passLast = passWordList.pop() ?? "";
  const passHead = passWordList.length > 0 ? `${passWordList.join(" ")} ` : "";
  const passTurnButton = (
    <button {...corner("turn", otherTurn ? "passAll" : "endTurn", passTurnLabel, blocked || autoPassRefused ? "dim" : "secondary")}
      data-corner-guard-keys=""
      disabled={blocked || autoPassRefused}
      onClick={showIdle ? undefined : () => {
        if (priorityMode !== effectivePriorityPassingMode()) return;
        const liveKey = passTurnWindowKey(useGameStore.getState(), priorityMode);
        if (!pressAnswersWindow(drawnTurnWindow.current, liveKey, pressBegan.current)) return;
        void dispatchPassTurn();
      }}
      aria-describedby={showIdle ? undefined : passToEndTooltipId}
      className={cornerButtonClass("secondary", "secondary", blocked || autoPassRefused, "corner-action-turn")}
    >
      <CornerLabel>
        {passHead}
        {/* The arrow stays with the last word, so it never wraps onto a line alone. */}
        <span className="whitespace-nowrap">
          {passLast}
          <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="ml-[0.25em] inline-block size-3 align-text-bottom" aria-hidden>
            <path fillRule="evenodd" d="M2 10a.75.75 0 0 1 .75-.75h12.59l-2.1-1.95a.75.75 0 1 1 1.02-1.1l3.5 3.25a.75.75 0 0 1 0 1.1l-3.5 3.25a.75.75 0 1 1-1.02-1.1l2.1-1.95H2.75A.75.75 0 0 1 2 10Z" clipRule="evenodd" />
          </svg>
        </span>
      </CornerLabel>
      {!showIdle && (
        <GameplayTooltip id={passToEndTooltipId} className="w-56">
          {t("actionButton.passToEndTooltip")}
        </GameplayTooltip>
      )}
    </button>
  );
  // While a Pass turn is held for a response the row stays an ordinary priority
  // window; this cancels the armed request (Enter does the same).
  const stopPassingButton = (
    <button {...corner("turn", "stopPassing", t("actionButton.stopPassing"), "stop")}
      onClick={() => void dispatchAction({ type: "CancelAutoPass" }).catch(() => undefined)}
      className={cornerButtonClass("stop", "secondary", false)}
    >
      <CornerLabel>{t("actionButton.stopPassing")}</CornerLabel>
    </button>
  );
  const turnControl = showStackPanel && heldForResponse
    ? (cancelSeatCount ?? 0) > 0 ? stopPassingButton : null
    : isEndingTurn ? null : passTurnButton;

  // Cancelling a Pass turn keeps the place of the button that armed it; the
  // Resolve All run's cancel is its own main button when nothing else is.
  const cancelAutoPassButton = isResolvingStack ? (
    <button {...corner(showPriorityPanel ? "all" : "main", "cancelRun", t("actionButton.resolvingStack"), "stop")}
      onClick={() => void dispatchAction({ type: "CancelAutoPass" }).catch(() => undefined)}
      className={cornerButtonClass("stop", showPriorityPanel ? "secondary" : "primary", false)}
    >
      <CornerLabel>{t("actionButton.resolvingStack")}</CornerLabel>
    </button>
  ) : stopPassingButton;
  const passingNote = (
    <div
      data-corner-slot={showPriorityPanel ? (showStackPanel ? "note" : "all") : "main"}
      data-corner-face="note"
      role="status"
      className={`corner-action-button corner-action-note ${showPriorityPanel ? CORNER_SIZE.secondary : CORNER_SIZE.primary} flex min-w-0 !flex-row items-center justify-center gap-[3.5px] rounded-lg border border-amber-300/25 bg-amber-950/40 px-1.5 text-center font-semibold [overflow-wrap:normal] leading-tight text-amber-200`}
    >
      <CornerLabel>
        <span className="inline-flex items-center gap-[3.5px]">
          <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="size-3 shrink-0 animate-spin" aria-hidden>
            <path fillRule="evenodd" d="M15.312 11.424a5.5 5.5 0 0 1-9.201 2.466l-.312-.311h2.451a.75.75 0 0 0 0-1.5H4.5a.75.75 0 0 0-.75.75v3.75a.75.75 0 0 0 1.5 0v-2.033l.364.363a7 7 0 0 0 11.712-3.138.75.75 0 0 0-1.449-.39Zm-10.624-2.85a5.5 5.5 0 0 1 9.201-2.465l.312.31H11.75a.75.75 0 0 0 0 1.5h3.75a.75.75 0 0 0 .75-.75V3.42a.75.75 0 0 0-1.5 0v2.033l-.364.364A7 7 0 0 0 3.074 8.227a.75.75 0 0 0 1.449.39l.165-.044Z" clipRule="evenodd" />
          </svg>
          {t("actionButton.passing")}
        </span>
      </CornerLabel>
    </div>
  );

  const resolveAllButton = showStackPanel && !isResolvingStack ? (
    <button {...corner("all", "resolveAll", t("actionButton.resolveAll"), showIdle || actionBlocked ? "dim" : "secondary")}
      disabled={showIdle || actionBlocked}
      onClick={showIdle ? undefined : () => void dispatchResolveAll(playerId)}
      aria-describedby={showIdle ? undefined : resolveAllTooltipId}
      className={cornerButtonClass("secondary", "secondary", showIdle || actionBlocked)}
    >
      <CornerLabel>{t("actionButton.resolveAll")}</CornerLabel>
      {!showIdle && (
        <GameplayTooltip id={resolveAllTooltipId}>
          {t("actionButton.resolveAllTooltip")}
        </GameplayTooltip>
      )}
    </button>
  ) : null;
  const autoPassControl = showCancelButton ? cancelAutoPassButton : showAutoPassNote ? passingNote : null;
  const companionLabel = t("actionButton.companionToHand");
  const plainOffer = (id: string, label: string, action: GameAction) => (
    <button
      key={id}
      {...corner(`offer-${id}`, id, label, actionBlocked ? "dim" : "amber")}
      disabled={actionBlocked}
      onClick={() => dispatchAction(action)}
      className={cornerButtonClass("amber", "secondary", actionBlocked, "corner-action-offer")}
      title={label}
    >
      <span data-corner-label="" className="corner-action-offer-label corner-action-offer-plain inline-flex min-w-0 items-center gap-0.5">
        <span className="corner-action-offer-text min-w-0">{label}</span>
      </span>
    </button>
  );
  const engineOffers = !showPriorityPanel || idle || isResolvingStack ? [] : [
    ...(canCompanionToHand ? [plainOffer("companion", companionLabel, { type: "CompanionToHand" })] : []),
    // CR 734.1: a source the board can't undo, such as a sacrificed Treasure, is named here.
    ...(reversibleManaAbilities ?? []).map(({ object_id, name }) =>
      plainOffer(`undo-${object_id}`, t("actionButton.undoManaAbility", { name }), { type: "UntapLandForMana", data: { object_id } })),
    // CR 116.2c: pay a continuous effect's printed termination cost.
    // The engine offers this at any priority window while the effect lives and the cost is payable.
    ...endContinuousEffectOffers.map((offer) => {
      const label = t("actionButton.endContinuousEffect", { source: offer.data.source_name });
      return (
        <button
          key={offer.data.group}
          {...corner(`offer-${offer.data.group}`, `offer-${offer.data.group}`, label, actionBlocked ? "dim" : "amber")}
          disabled={actionBlocked}
          onClick={() => dispatchAction(offer)}
          className={cornerButtonClass("amber", "secondary", actionBlocked, "corner-action-offer")}
          title={label}
        >
          <span data-corner-label="" className="corner-action-offer-label inline-flex min-w-0 items-center gap-1">
            {/* Every offer is its own full-width row: the whole name wraps at spaces
                and the cost sits beside it, so neither is ever cut. */}
            <span className="corner-action-offer-text min-w-0">{label.replace(/\s+—$/, "\u00a0—")}</span>
            <ManaCostSymbols cost={offer.data.cost} size="xs" className="inline-flex shrink-0 items-center gap-0.5" />
          </span>
        </button>
      );
    }),
  ];

  const panelRows = (
    <>
        {mode === "combat-attackers" && (
          <>
            {reopenedReason != null && (
              <div
                role="status"
                className="corner-action-note flex min-w-0 items-center justify-center gap-[3.5px] rounded-lg border border-amber-300/25 bg-amber-950/40 px-1.5 py-1 text-center text-xs font-semibold leading-tight text-amber-200"
              >
                {reopenedReason}
              </div>
            )}
            {selectedAttackers.length > 0 ? (
              <button {...corner("main", "confirmAttackers", String(selectedAttackers.length), "resolve")}
                ref={confirmAttackersRef}
                disabled={actionBlocked}
                onClick={handleConfirmAttackers}
                className={cornerButtonClass("resolve", "primary", actionBlocked)}
              >
                <CornerLabel>{t("actionButton.confirmAttackers", { count: selectedAttackers.length })}</CornerLabel>
              </button>
            ) : (
              <button {...corner("main", skipArmed === "attackers" ? "attackNoneConfirm" : "attackNone", String(skipArmed), "secondary")}
                data-corner-confirmation={skipArmed === "attackers" ? "" : undefined}
                data-corner-guard-keys=""
                disabled={actionBlocked}
                onClick={() => handleSkipConfirm("attackers")}
                className={cornerButtonClass("secondary", "primary", actionBlocked)}
              >
                <CornerLabel>
                  {skipArmed === "attackers"
                  ? t("actionButton.attackWithNoneConfirm")
                  : t("actionButton.attackWithNone")}
                </CornerLabel>
              </button>
            )}
            <div className="corner-action-secondary">
              {selectedAttackers.length > 0 ? (
                <button {...corner("turn", "clearAttackers", "clearAttackers", "amber")}
                  disabled={actionBlocked}
                  onClick={handleClearAttackers}
                  className={cornerButtonClass("amber", "secondary", actionBlocked)}
                >
                  <CornerLabel>{t("actionButton.clearAttackers")}</CornerLabel>
                </button>
              ) : (
                <button {...corner("turn", "attackAll", "attackAll", "amber")}
                  disabled={actionBlocked}
                  onClick={() => selectAllAttackers(offeredAttackerIds)}
                  className={cornerButtonClass("amber", "secondary", actionBlocked)}
                >
                  <CornerLabel>{t("actionButton.attackWithAll")}</CornerLabel>
                </button>
              )}
            </div>
          </>
        )}

        {mode === "combat-blockers" && (
          <>
            {blockerPairs.length > 0 ? (
              <>
                <button {...corner("main", "confirmBlockers", String(blockerPairs.length), "resolve")}
                  disabled={actionBlocked}
                  onClick={handleConfirmBlockers}
                  className={cornerButtonClass("resolve", "primary", actionBlocked)}
                >
                  <CornerLabel>{t("actionButton.confirmBlockers", { count: blockerPairs.length })}</CornerLabel>
                </button>
                <div className="corner-action-secondary">
                  <button {...corner("turn", "resetBlocks", "resetBlocks", "secondary")}
                    disabled={actionBlocked}
                    onClick={handleClearBlockers}
                    className={cornerButtonClass("secondary", "secondary", actionBlocked)}
                  >
                    <CornerLabel>{t("actionButton.resetBlocks")}</CornerLabel>
                  </button>
                </div>
              </>
            ) : (
              <>
                <button {...corner("main", skipArmed === "blockers" ? "blockNoneConfirm" : "blockNone", String(skipArmed), "secondary")}
                  data-corner-confirmation={skipArmed === "blockers" ? "" : undefined}
                  data-corner-guard-keys=""
                  disabled={actionBlocked}
                  onClick={() => handleSkipConfirm("blockers")}
                  className={cornerButtonClass("secondary", "primary", actionBlocked)}
                >
                  <CornerLabel>
                    {skipArmed === "blockers"
                    ? t("actionButton.blockWithNoneConfirm")
                    : t("actionButton.blockWithNone")}
                  </CornerLabel>
                </button>
              </>
            )}
          </>
        )}

        {showPriorityPanel && (
          <>
            {engineOffers.length > 0 && <div className="corner-action-offers">{engineOffers}</div>}
            {/* Waiting offers no action: when priority arrives the button counts as a new offer, so a press made while Waiting still shows is dropped. */}
            <button {...corner("main", mainFace === "idle" ? "idle" : mainFace.label, mainFace === "idle" ? "idle" : mainFace.label, mainLooksOff ? "dim" : mainFace === "idle" ? "secondary" : mainFace.tone)}
              data-corner-pass-button=""
              // `disabled` would take the focus off it (see disabledRows).
              disabled={primaryBlocked && !mainOff}
              aria-disabled={mainOff || undefined}
              data-corner-still={mainOff && !mainLooksOff ? "" : undefined}
              onClick={mainOff ? undefined : () => passOnce(pressBegan.current)}
              aria-describedby={mainLooksOff ? undefined : priorityDescriptionId}
              className={cornerButtonClass(
                mainFace === "idle" ? "secondary" : mainFace.tone,
                "primary",
                mainLooksOff,
                attentionClass,
              )}
            >
              <CornerLabel>{mainFace === "idle" ? t("playerLatency.waiting") : mainFace.label}</CornerLabel>
              {!mainLooksOff && (
                <GameplayTooltip id={priorityDescriptionId}>
                  {showStackPanel ? t("actionButton.resolveTooltip") : t("actionButton.priorityTooltip")}
                </GameplayTooltip>
              )}
            </button>
            <div className="corner-action-secondary">
              {turnControl}
              {resolveAllButton}
              {autoPassControl}
            </div>
          </>
        )}

        {/* Nothing to answer: a note where the main button was, and the stop beneath it. */}
        {!showPriorityPanel && autoPassControl && (
          <>
            {isResolvingStack ? cancelAutoPassButton : passingNote}
            {!isResolvingStack && showCancelButton && <div className="corner-action-secondary">{stopPassingButton}</div>}
          </>
        )}
    </>
  );
  // From a press until the next decision is there the panel keeps its buttons, switched off, instead of turning to Waiting
  // and back. Whatever there is to stop can be stopped, and so does every other button act that the window still offers.
  const pending = own || showIdle;
  const run = showCancelButton ? (isResolvingStack ? "cancelRun" : "stopPassing") : showAutoPassNote ? "note" : "";
  const standing = showPriorityPanel && !idle ? [
    ...(turnControl === passTurnButton && !autoPassRefused ? [otherTurn ? "passAll" : "endTurn"] : []),
    ...(resolveAllButton ? ["resolveAll"] : []),
    ...(isResolvingStack ? [] : [...(canCompanionToHand ? ["companion"] : []), ...(reversibleManaAbilities ?? []).map((each) => `undo-${each.object_id}`), ...endContinuousEffectOffers.map((each) => `offer-${each.data.group}`)]),
  ] : [];
  // From the player's own pass press until a decision of theirs is drawn (the game's own passes are none), only what
  // stops something still acts.
  const decided = !own && canActForWaitingState && !passesItself;
  const unanswered = asked && !decided;
  useLayoutEffect(() => { if (decided && asked) usePassPress.setState({ unanswered: null }); }, [decided, asked]);
  const open = (press: string | undefined) => press !== undefined
    && (press === run || (press === "stopPassing" && turnControl === stopPassingButton)
      || (!actionBlocked && !awaitingPassDecision && !unanswered && standing.includes(press)));
  // Online the game's own pass is on its way like a press, and is none of the player's: it does not start the wait over.
  const gameSends = useRef(false);
  gameSends.current = actionBlocked && ((!newGame && gameSends.current) || selfPassing);
  const held = useSettledRows(panelRows, pending, sending || awaitingPassDecision || presentingAnswer || (actionBlocked && !gameSends.current), run, open, mainStill, selfPassing, unanswered, gameSessionGeneration);
  if (!showPriorityPanel) lastMain.current = null;
  else if (!pending || !held.settledShown) lastMain.current = mainFace;
  const acts = (target: EventTarget) => open((target as Element).closest<HTMLElement>("button[data-corner-press]")?.dataset.cornerPress);
  // The lock disables presses without redrawing the same offer.
  const offered = !sending && !mainOff && (mode === "priority-empty" || mode === "priority-stack") && !passWithheld ? windowKey : null;
  useLayoutEffect(() => {
    const shown = passPresses.shown;
    if (actionBlocked && offered !== null && shown?.key === offered) {
      // Keep the draw time for held presses; global Space must begin after the lock.
      return () => { shown.unlockedAt = performance.now(); };
    }
    showPassWindow(actionBlocked ? null : offered, () => {
      const button = panelRef.current?.querySelector<HTMLButtonElement>(PASS_BUTTON_SELECTOR);
      return button != null && canPressMain(button);
    });
  }, [offered, actionBlocked]);
  useEffect(() => () => showPassWindow(undefined), []);
  // The offer or mode can change while the same button stays on screen. A lock
  // disables clicks without changing when the offer was drawn.
  const turnOffered = showPriorityPanel && turnControl === passTurnButton && !autoPassRefused
    ? turnWindowKey : null;
  useLayoutEffect(() => {
    drawnTurnWindow.current = drawPassWindow(drawnTurnWindow.current, turnOffered);
  }, [turnOffered]);
  const passPressOffer = (button: HTMLElement | null): string | undefined => {
    const action = button?.dataset.cornerPress;
    if (button?.matches(PASS_BUTTON_SELECTOR)) return JSON.stringify([action, windowKey]);
    if (action === "endTurn" || action === "passAll") return JSON.stringify([action, turnWindowKey]);
    return undefined;
  };
  const pressOffer = (button: HTMLElement | null) => passPressOffer(button) ?? button?.dataset.cornerPress;
  // While held, a click on a settled button (a pointer, or a focused one's native Enter or Space activation) does nothing: the buttons'
  // actions are on their way or not theirs to take. A pointer press that began on a held row does nothing either,
  // even when it ends after the hold (main's buttons were disabled when it began). Otherwise the press guard decides.
  const pressBeganHeld = useRef(false);
  const onPanelPointerDownCapture = (event: PointerEvent) => {
    pointerBegan.current = pressTime(event.nativeEvent);
    pointerOffer.current = passPressOffer((event.target as Element).closest("button")) ?? null;
    pressBeganHeld.current = held.holding && !acts(event.target);
    pressGuard.onPointerDownCapture(event);
  };
  const onPanelClickCapture = (event: MouseEvent) => {
    const activation = keyClick.current;
    const button = (event.target as Element).closest<HTMLButtonElement>("button");
    const offer = pressOffer(button);
    let changed = false;
    if (event.detail === 0 && activation && activation.press.button === button) {
      pressBegan.current = activation.press.began;
      changed = activation.press.offer !== offer;
      keyPresses.current.delete(activation.key);
      keyClick.current = null;
    } else {
      pressBegan.current = event.detail > 0 ? pointerBegan.current : pressTime(event.nativeEvent);
    }
    // Only the pointer's own click ends its press: a keyboard click in between leaves the record alone.
    const beganHeld = event.detail > 0 && pressBeganHeld.current;
    if (event.detail > 0) {
      changed = pointerOffer.current !== null && pointerOffer.current !== offer;
      pointerOffer.current = null;
      pressBeganHeld.current = false;
    }
    if (!(held.holding && !acts(event.target)) && !beganHeld && !changed) return pressGuard.onClickCapture(event);
    event.preventDefault();
    event.stopPropagation();
  };
  // Native Enter activates on keydown and Space activates on keyup. Only the click
  // produced by that event may take the timestamp. A canceled event has no click.
  const expectKeyClick = (key: PanelKey, press: KeyPress) => {
    const activation = { key, press };
    keyClick.current = activation;
    window.setTimeout(() => {
      if (keyClick.current === activation) keyClick.current = null;
      if (keyPresses.current.get(key) === press) keyPresses.current.delete(key);
    });
  };
  const onPanelKeyDownCapture = (event: KeyboardEvent) => {
    if (event.key !== " " && event.key !== "Enter") return;
    const button = (event.target as Element).closest<HTMLButtonElement>("button[data-corner-press]");
    if (!button) return;
    if (!event.repeat) {
      keyPresses.current.set(event.key, {
        button,
        began: pressTime(event.nativeEvent),
        refused: (held.holding && !acts(button)) || (button.matches(PASS_BUTTON_SELECTOR) && !canPressMain(button)),
        offer: pressOffer(button),
      });
    }
    const press = keyPresses.current.get(event.key);
    if (!press || press.button !== button || press.refused || (event.repeat && event.key === "Enter")) {
      event.preventDefault();
    } else if (event.key === "Enter") {
      expectKeyClick(event.key, press);
    }
  };
  const onPanelKeyUpCapture = (event: KeyboardEvent) => {
    if (event.key !== " " && event.key !== "Enter") return;
    if (event.key === "Enter") return;
    const button = (event.target as Element).closest<HTMLButtonElement>("button[data-corner-press]");
    if (!button) return;
    const press = keyPresses.current.get(event.key);
    if (!press || press.refused || press.button !== button || press.offer !== pressOffer(button)) {
      keyPresses.current.delete(event.key);
      event.preventDefault();
      return;
    }
    expectKeyClick(event.key, press);
  };

  return (
    <>
      <div ref={panelRef} className="corner-action-panel rounded-[9px] border border-white/10 bg-slate-950/92 shadow-[0_12px_32px_rgba(15,23,42,0.45)]" data-action-button-panel onPointerDownCapture={onPanelPointerDownCapture} onClickCapture={onPanelClickCapture} onKeyDownCapture={onPanelKeyDownCapture} onKeyUpCapture={onPanelKeyUpCapture} onBlurCapture={clearKeys} data-corner-held={held.holding ? "" : undefined}>
        {held.rows}
      </div>

      {mode === "combat-blockers" && pendingBlocker !== null && (
        <BlockPrompt text={t("actionButton.selectAttackerForBlocker")} />
      )}

      {showTargetPicker && (
        <AttackTargetPicker
          validTargets={validAttackTargets}
          validTargetsByAttacker={validAttackTargetsByAttacker}
          selectedAttackers={selectedAttackers}
          openerRef={confirmAttackersRef}
          onConfirm={handleTargetPickerConfirm}
          onCancel={() => setShowTargetPicker(false)}
        />
      )}
    </>
  );
}

import {
  Component, Suspense, type ComponentProps, type CSSProperties, type RefObject, useCallback, useEffect,
  useLayoutEffect, useRef, useState, type ReactNode,
} from "react";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

import { GAME_Z_LAYER } from "../../constants/ui";
import { useCanActForWaitingState, getPlayerId } from "../../hooks/usePlayerId";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight";
import { useMediaQuery } from "../../hooks/useMediaQuery";
import { reportBoundaryError } from "../../services/telemetryEvents";
import { useGameStore } from "../../stores/gameStore";
import { getOpponentDisplayName } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import type { DiceRollPayload } from "../../stores/uiStore";
import type { Coin3D as Coin3DImpl } from "./dice3d/Coin3D.tsx";
import type { Dice3D as Dice3DImpl } from "./dice3d/Dice3D.tsx";
import { BANNER_TITLE_GUTTERS, useBannerTitleFit } from "./bannerTitle";
import { loadCoin3DModule, loadDice3DModule } from "./dice3d/loaders";
import { safeLazy, warnOnce } from "./dice3d/safeLazy";

// Code-split the WebGL renderer: `three` only loads when a die is actually
// rolled, keeping it out of the main bundle. The roll is cosmetic, so a chunk
// that is missing after a deploy degrades to the static face (`safeLazy`)
// instead of throwing into the app-level ErrorBoundary and unmounting the game.
const Dice3D = safeLazy(
  "Dice3D",
  loadDice3DModule,
  (m) => m.Dice3D,
  function StaticDice3D({ result, size, onSettle }: Dice3DFallbackProps) {
    return <SettledPlaceholder label={String(result)} size={size} onSettle={onSettle} />;
  },
);
const Coin3D = safeLazy(
  "Coin3D",
  loadCoin3DModule,
  (m) => m.Coin3D,
  function StaticCoin3D({ face, labels, size, onSettle }: Coin3DFallbackProps) {
    return <SettledPlaceholder label={labels?.[face] ?? face} size={size} onSettle={onSettle} />;
  },
);

// Prop types come from the real components (type-only imports are erased, so
// `three` stays out of the main bundle).
type Dice3DFallbackProps = ComponentProps<typeof Dice3DImpl>;
type Coin3DFallbackProps = ComponentProps<typeof Coin3DImpl>;

const DIE_SIZE = 132;
/** The coin's size in the compact arrangement: a bottom-docked log on a short
 *  screen leaves too little board above it for the full face. */
const COIN_SIZE_COMPACT = 80;

// Accent RGB triples (sans `rgb(...)`) so they compose into rgba()/gradients.
const GOLD = "251,191,36"; // amber-400 — the winner / emphasis accent
const NEUTRAL = "148,163,184"; // slate-400 — a non-decisive die
const IGNORED = "100,116,139"; // slate-500 — a dropped/ignored die, still shown so the roll stays auditable
const COIN_WON = "52,211,153"; // emerald-400 — the flipper won
const COIN_LOST = "251,113,133"; // rose-400 — the flipper lost

/** The smallest the 36px (`text-4xl`) roll-winner caption shrinks to before it wraps instead. */
const WINNER_CAPTION_MINIMUM_REM = 1.5;
/** The smallest the 24px (`text-2xl`) coin-flip outcome shrinks to before it wraps instead. */
const COIN_OUTCOME_MINIMUM_REM = 1.125;

let nextRollKey = 1;
const rollKeys = new WeakMap<DiceRollPayload, string>();

/** Cached WebGL-availability probe. The dice overlay is the first component in
 *  the app that needs WebGL, so it must degrade gracefully where it's absent. */
let webglSupported: boolean | null = null;
function hasWebGL(): boolean {
  if (webglSupported !== null) return webglSupported;
  try {
    const canvas = document.createElement("canvas");
    webglSupported = Boolean(canvas.getContext("webgl2") ?? canvas.getContext("webgl"));
  } catch {
    webglSupported = false;
  }
  return webglSupported;
}

/**
 * Full-screen dice-roll / coin-flip moment. Gated on `uiStore.diceRoll` (set by
 * `flashDiceRoll`), it animates the engine's already-known result in real 3D.
 * `fixed inset-0` with AnimatePresence; its backdrop button skips the roll
 * unless the roll has yielded to a decision prompt (below). Falls back to a static result under reduced-motion, when
 * WebGL is unavailable, or when an ability roll never reports its landing
 * (`uiStore.diceRollStalled`). The roll is cosmetic, so degrading is safe.
 *
 * Sits at `z-[55]` — above the `z-50` board overlays (turn banner, mulligan) so
 * the roll is never occluded mid-animation. The starting-player contest is also
 * sequenced ahead of the mulligan UI in `GamePage` (CR 103.1 before CR 103.5),
 * so the two never compete; the raised z-index is defense-in-depth for in-game
 * rolls that can fire while other overlays are up.
 *
 * An in-game roll yields while this player has a decision to make (the roll's
 * own result can open one), or while a physical contest is on screen (it takes
 * clicks without naming one acting player): the result moves to the top, drops beneath the
 * dialog layers so a prompt draws over it, and lets every click through, with
 * no backdrop, skip button, hint or Escape binding. It still closes on its own
 * countdown. The contest never yields: it holds until the player dismisses it.
 *
 * Its side gutters bound the captions that name a player (the roll winner, a
 * coin flip's outcome): each sits in a row as wide as the overlay inside them,
 * and fits itself to that row (`bannerTitle`).
 *
 * The backdrop dims the whole screen, but the roll centres horizontally on the
 * board (`boardRef`, GamePage's board column), so a game log docked beside the
 * board does not push it off the board's centre.
 */
export function DiceRollOverlay({ boardRef }: { boardRef?: RefObject<HTMLElement | null> } = {}) {
  const diceRoll = useUiStore((s) => s.diceRoll);
  const diceRollStalled = useUiStore((s) => s.diceRollStalled);
  const skipDiceRoll = useUiStore((s) => s.skipDiceRoll);
  const shouldReduceMotion = useReducedMotion();
  const { t } = useTranslation();
  // A roll whose landing never arrived shows its static result, as one whose
  // renderer threw does (the boundary's fallback).
  const animate = !shouldReduceMotion && hasWebGL() && !diceRollStalled;
  const canAct = useCanActForWaitingState();
  const waitingForType = useGameStore((s) => s.waitingFor?.type);
  const isCompactHeight = useIsCompactHeight();
  const logPanelOpen = useUiStore((s) => s.logPanelOpen);
  // Below `lg` the log docks under the board (GamePage's `lg:flex-row` and the
  // panel's `lg:h-full`); at `lg` it is a side column that does not shorten the
  // board. This overlay is portaled to `document.body` and spans the viewport;
  // a bottom-docked log on a compact height leaves little board visible above
  // it, so the coin shrinks and the top padding tightens to fit.
  const logDocksBelow = !useMediaQuery("(min-width: 1024px)");
  const coarsePointer = useMediaQuery("(pointer: coarse)");
  const tightHeight = isCompactHeight && logPanelOpen && logDocksBelow;
  // The starting-player roll on a short screen packs its heading, dice, winner and hint into the height (see ContestDice).
  const startingContestShort = isCompactHeight && diceRoll?.context === "startingPlayer";
  const yieldsToPrompt =
    diceRoll?.context !== "startingPlayer" &&
    (waitingForType === "PhysicalContest" || (canAct && waitingForType !== "Priority"));
  const boardBox = useBoardColumnInsets(boardRef, diceRoll !== null);

  // Tap-to-skip via keyboard: Escape dismisses the current roll (advancing to
  // the next queued one, or clearing the overlay). Bound only while a roll is
  // showing and not yielding, so it never shadows Escape elsewhere.
  useEffect(() => {
    if (!diceRoll || yieldsToPrompt) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        skipDiceRoll();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [diceRoll, yieldsToPrompt, skipDiceRoll]);

  // Prefetch the code-split 3D chunk on mount. Every game opens with the
  // starting-player contest (CR 103.1), so `three` is needed within seconds —
  // warming it here means the first roll animates instead of flashing the static
  // fallback while the chunk downloads. Skipped where we'd never animate.
  useEffect(() => {
    if (shouldReduceMotion || !hasWebGL()) return;
    // Best-effort warm-up: a failed prefetch must not become an unhandled
    // rejection; the render path degrades on its own.
    void loadDice3DModule().catch(() => {});
    void loadCoin3DModule().catch(() => {});
  }, [shouldReduceMotion]);

  // CR 103.1 contest holds for input, so its hint reads "click/tap to
  // continue"; an ability roll auto-advances, so clicking or tapping early
  // just skips it. The copy tracks the same `context` axis that decides whether
  // the roll auto-advances (see `scheduleDiceAdvance` in uiStore), so
  // affordance and behaviour stay in sync. The verb follows the pointer type.
  const dismissHint = diceRoll?.context === "startingPlayer"
    ? t(coarsePointer ? "diceRoll.continue" : "diceRoll.continueClick")
    : t(coarsePointer ? "diceRoll.skip" : "diceRoll.skipClick");

  return (
    <AnimatePresence>
      {diceRoll && (
        <motion.div
          className={`fixed inset-0 flex justify-center pointer-events-none ${
            yieldsToPrompt
              ? `${GAME_Z_LAYER.boardChoiceGrid} items-start ${tightHeight ? "pt-2" : "pt-16"}`
              : "z-[55] items-center"
          } ${BANNER_TITLE_GUTTERS}`}
          role="status"
          aria-live="polite"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.25 }}
        >
          {/* Vignette backdrop: darker at the edges, focusing the eye centrally.
              Clickable (pointer-events re-enabled) to skip the roll — the overlay
              itself stays pointer-events-none so it never traps board input. */}
          {!yieldsToPrompt && (
            <button
              type="button"
              aria-label={dismissHint}
              onClick={skipDiceRoll}
              className="absolute inset-0 cursor-pointer bg-[radial-gradient(circle_at_center,rgba(2,6,23,0.55),rgba(2,6,23,0.86)_70%)] backdrop-blur-[2px] pointer-events-auto"
            />
          )}
          <div
            data-testid="dice-roll-board-box"
            className={`absolute flex justify-center ${
              yieldsToPrompt ? `items-start ${tightHeight ? "pt-2" : "pt-16"}` : "items-center"
            } ${BANNER_TITLE_GUTTERS}`}
            style={boardBox ?? FULL_SCREEN}
          >
          <div className={`relative flex w-full flex-col items-center ${tightHeight || startingContestShort ? "gap-2" : "gap-6"}`}>
          {/* Keyed by payload identity so each roll the FIFO advances to gets a
              fresh component instance (resets settle state, re-runs the 3D mount),
              and by `animate` so a roll that falls back to its static face
              remounts already landed. */}
          <DiceRollBoundary
            key={`${diceRollKey(diceRoll)}:${animate ? "animated" : "static"}`}
            fallback={<DiceRollContent payload={diceRoll} animate={false} compact={tightHeight} />}
          >
            <DiceRollContent payload={diceRoll} animate={animate} compact={tightHeight} />
          </DiceRollBoundary>
          {!yieldsToPrompt && (
            <motion.span
              className={`pointer-events-none text-center font-medium uppercase tracking-[0.2em] text-slate-300 ${tightHeight ? "text-sm" : startingContestShort ? "text-xs" : "text-[clamp(1rem,1.6vmin+0.5rem,2rem)]"}`}
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              transition={{ delay: 1, duration: 0.5 }}
            >
              {dismissHint}
            </motion.span>
          )}
          </div>
          </div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

const FULL_SCREEN: CSSProperties = { inset: 0 };

/** The horizontal offset a transform adds to the element (a screen shake), so
 *  the box follows the board's layout, not a frame of its shake. */
function translateX(element: HTMLElement): number {
  const transform = getComputedStyle(element).transform;
  if (!transform || transform === "none" || typeof DOMMatrixReadOnly === "undefined") return 0;
  return new DOMMatrixReadOnly(transform).m41;
}

/**
 * The element's left and right edges as insets from the viewport's, full
 * height, kept current while `active`: the board column narrows when the game
 * log docks beside it and widens when it closes. Only the horizontal edges
 * follow the board, as the board's choice buttons do; vertical placement stays
 * the viewport's, so a log docked below a short board never pushes the roll
 * off the top of the screen. Null without an element, so the caller falls back
 * to the whole screen; an element attached after the roll starts is picked up
 * on the next frame.
 */
function useBoardColumnInsets(ref: RefObject<HTMLElement | null> | undefined, active: boolean): CSSProperties | null {
  const [insets, setInsets] = useState<CSSProperties | null>(null);
  useLayoutEffect(() => {
    if (!active || !ref) {
      setInsets(null);
      return;
    }
    let frame = 0;
    let detach = () => {};
    const attach = () => {
      const element = ref.current;
      if (!element) {
        frame = requestAnimationFrame(attach);
        return;
      }
      const measure = () => {
        const box = element.getBoundingClientRect();
        const shift = translateX(element);
        const left = box.left - shift;
        const right = window.innerWidth - (box.right - shift);
        setInsets((prev) => (prev && prev.left === left && prev.right === right
          ? prev : { top: 0, bottom: 0, left, right }));
      };
      measure();
      const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
      observer?.observe(element);
      window.addEventListener("resize", measure);
      detach = () => {
        observer?.disconnect();
        window.removeEventListener("resize", measure);
      };
    };
    attach();
    return () => {
      cancelAnimationFrame(frame);
      detach();
    };
  }, [ref, active]);
  return insets;
}

/**
 * Keeps a failure inside the cosmetic dice/coin render local rather than letting
 * it reach the app-level ErrorBoundary, which would unmount the whole game
 * route. The animation is dropped but the engine's result is not: `fallback`
 * re-renders the same payload statically (roll-winner caption, coin outcome).
 * The error is still reported to telemetry like any other caught render error,
 * so a real WebGL crash does not go unseen.
 */
class DiceRollBoundary extends Component<
  { children: ReactNode; fallback: ReactNode },
  { failed: boolean }
> {
  state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  componentDidCatch(error: Error): void {
    reportBoundaryError(error);
    warnOnce("DiceRollBoundary", "dice roll render failed; showing the static result.", error);
  }

  render(): ReactNode {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

/** Stable identity for a payload so the FIFO advancing from one roll to the next
 *  remounts `DiceRollContent` instead of reconciling stale settle state. */
function diceRollKey(payload: DiceRollPayload): string {
  const existing = rollKeys.get(payload);
  if (existing) return existing;
  const key = String(nextRollKey++);
  rollKeys.set(payload, key);
  return key;
}

function DiceRollContent({
  payload,
  animate,
  compact,
}: {
  payload: DiceRollPayload;
  animate: boolean;
  compact: boolean;
}) {
  const { t } = useTranslation();
  const speedMultiplier = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const settleDiceRoll = useUiStore((s) => s.settleDiceRoll);
  // An ability roll's close countdown starts when its dice or coin land, not
  // at mount: the 3D renderer only starts once its lazy chunk and WebGL are
  // ready, so a countdown from mount could close the overlay before the result
  // shows. The starting-player contest holds until the player dismisses it, so
  // it has no countdown to start.
  const onLanded = useCallback(() => settleDiceRoll(payload), [settleDiceRoll, payload]);

  const playerLabel = (playerId: number): string =>
    playerId === getPlayerId() ? t("diceRoll.you") : getOpponentDisplayName(playerId);

  if (payload.kind === "coin") {
    return (
      <CoinFlip
        payload={payload}
        animate={animate}
        compact={compact}
        speedMultiplier={speedMultiplier}
        playerLabel={playerLabel}
        onLanded={onLanded}
      />
    );
  }

  return payload.context === "startingPlayer" ? (
    <ContestDice
      payload={payload}
      animate={animate}
      speedMultiplier={speedMultiplier}
      playerLabel={playerLabel}
    />
  ) : (
    <InGameDice
      payload={payload}
      animate={animate}
      speedMultiplier={speedMultiplier}
      onLanded={onLanded}
    />
  );
}

/**
 * A coin flip, landing on the engine's already-known result. Nothing gives the
 * result away before the coin lands: the frame stays neutral, and the won/lost
 * colour, glow and banner all arrive with the landing, the way ContestDice
 * holds its caption until `revealed`.
 */
function CoinFlip({
  payload,
  animate,
  compact,
  speedMultiplier,
  playerLabel,
  onLanded,
}: {
  payload: Extract<DiceRollPayload, { kind: "coin" }>;
  animate: boolean;
  compact: boolean;
  speedMultiplier: number;
  playerLabel: (playerId: number) => string;
  onLanded: () => void;
}) {
  const { t } = useTranslation();
  // The static face has no flip to wait for, so it starts landed.
  const [settled, setSettled] = useState(!animate);
  const onSettle = useCallback(() => setSettled(true), []);

  useEffect(() => {
    if (settled) onLanded();
  }, [settled, onLanded]);

  // No engine-named face: `won` (relative to the flipping player) maps to a
  // heads/tails depiction. We show "heads" on a win, a pure display choice.
  const face = payload.won ? "heads" : "tails";
  const resultAccent = payload.won ? COIN_WON : COIN_LOST;
  const outcome = payload.won
    ? t("diceRoll.wonCoinFlip", { name: playerLabel(payload.playerId) })
    : t("diceRoll.lostCoinFlip", { name: playerLabel(payload.playerId) });
  const outcomeRef = useBannerTitleFit(outcome, COIN_OUTCOME_MINIMUM_REM);
  // The board visible above the bottom log fits the coin only this small.
  const coinSize = compact ? COIN_SIZE_COMPACT : DIE_SIZE;

  return (
    <div
      className={`relative flex w-full flex-col items-center select-none ${compact ? "gap-2" : "gap-4"}`}
    >
      <span
        className={`font-semibold uppercase tracking-[0.25em] text-slate-400 ${compact ? "text-xs" : "text-sm"}`}
      >
        {t("diceRoll.coinFlip")}
      </span>
      <DieFace
        animate={animate}
        accent={settled ? resultAccent : NEUTRAL}
        emphasize={settled}
        size={coinSize}
        onSettle={onSettle}
      >
        {(handleSettle) =>
          animate ? (
            <Suspense fallback={<DiePlaceholder label="" size={coinSize} />}>
              <Coin3D
                face={face}
                speedMultiplier={speedMultiplier}
                onSettle={handleSettle}
                size={coinSize}
                labels={{ heads: t("diceRoll.heads"), tails: t("diceRoll.tails") }}
              />
            </Suspense>
          ) : (
            <DiePlaceholder label={t(`diceRoll.${face}`)} size={coinSize} />
          )
        }
      </DieFace>
      {/* Holds a one-line banner's height so the coin doesn't shift when it
          lands. A long name that wraps grows the row instead of spilling out.
          As wide as the overlay inside its gutters: the banner's line. */}
      <div
        className={`flex w-full items-center justify-center ${compact ? "min-h-8" : "min-h-14"}`}
      >
        {settled && (
          <motion.span
            ref={outcomeRef}
            className={`rounded-full border text-center text-balance font-extrabold uppercase tracking-wide ${
              compact ? "px-3 py-1 text-base" : "px-5 py-2 text-2xl"
            }`}
            initial={{ opacity: 0, scale: 0.82, y: 8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            transition={{ type: "spring", stiffness: 260, damping: 20 }}
            style={{
              color: `rgb(${resultAccent})`,
              borderColor: `rgba(${resultAccent},0.7)`,
              backgroundColor: `rgba(${resultAccent},0.14)`,
              boxShadow: `0 0 28px rgba(${resultAccent},0.32)`,
            }}
          >
            {outcome}
          </motion.span>
        )}
      </div>
    </div>
  );
}

/**
 * Starting-player contest (CR 103.1): the d20 roll-off that decides who chooses
 * the starting player, rendered one round at a time. Round 0 rolls every seat;
 * on a tie the tied-max group rerolls in the next round (the others drop out),
 * until one seat is the unique high roller — the engine's authoritative
 * `winner`. Rendering round-by-round (rather than
 * collapsing to last-roll-per-player) keeps the winner the visible high roller
 * of the round shown; the prior collapse could surface an eliminated seat's
 * higher earlier die as if it beat the winner's lower reroll. `rounds` and
 * `winner` come straight from the engine event — never recomputed here; the
 * caption names the roll winner, not the starting player.
 */
function ContestDice({
  payload,
  animate,
  speedMultiplier,
  playerLabel,
}: {
  payload: Extract<DiceRollPayload, { kind: "die" }>;
  animate: boolean;
  speedMultiplier: number;
  playerLabel: (playerId: number) => string;
}) {
  const { t } = useTranslation();
  // `rounds` is always present for the contest; fall back to a single round from
  // `rolls` for safety (e.g. an older event mid-deploy).
  const rounds = payload.rounds ?? [payload.rolls];
  // Reduced motion / no-WebGL: there's no per-round throw to watch, so jump to
  // the decisive final round (its high roller is the winner) instead of flashing
  // through rounds on timers.
  const [roundIndex, setRoundIndex] = useState(animate ? 0 : rounds.length - 1);
  const [settledCount, setSettledCount] = useState(0);
  const onDieSettle = useCallback(() => setSettledCount((c) => c + 1), []);

  const currentRolls = rounds[roundIndex] ?? [];
  const isFinalRound = roundIndex >= rounds.length - 1;
  const roundSettled = !animate || settledCount >= currentRolls.length;

  // Walk the reroll rounds: once a non-final round's dice settle, hold a beat so
  // the tie reads, then advance — the tied group rerolls (remounted by key).
  // The multiplier scales durations (2 is slowest), so the beat multiplies by it.
  useEffect(() => {
    if (!animate || isFinalRound || !roundSettled) return;
    const id = setTimeout(() => {
      setRoundIndex((r) => r + 1);
      setSettledCount(0);
    }, 1100 * speedMultiplier);
    return () => clearTimeout(id);
  }, [animate, isFinalRound, roundSettled, speedMultiplier]);

  const winner = payload.winner;
  const winnerIsYou = winner === getPlayerId();
  const revealed = isFinalRound && roundSettled && winner != null;
  const caption =
    winner != null
      ? winnerIsYou
        ? t("diceRoll.youWonRoll")
        : t("diceRoll.playerWonRoll", { name: getOpponentDisplayName(winner) })
      : null;
  const captionRef = useBannerTitleFit(caption ?? "", WINNER_CAPTION_MINIMUM_REM);
  const shortScreen = useIsCompactHeight();
  const { rowRef, size, slot } = useFittedDieSize(currentRolls.length, shortScreen ? CONTEST_DIE_GAP_SHORT : CONTEST_DIE_GAP, shortScreen ? SHORT_ROW_INSET : 0);
  // A short screen has no height for a second row, so each die keeps to its share of the width while a die fits it.
  const oneRow = shortScreen && slot !== undefined && slot >= MIN_FITTED_DIE_SIZE;

  return (
    <div className={`relative flex w-full flex-col items-center select-none ${shortScreen ? "gap-2" : "gap-8"}`}>
      <motion.span
        key={roundIndex}
        className={`${shortScreen ? "text-xs" : "text-sm"} font-semibold uppercase tracking-[0.25em] text-slate-400`}
        initial={{ opacity: 0, y: -8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.4 }}
      >
        {roundIndex === 0 ? t("diceRoll.rollingForFirst") : t("diceRoll.tieReroll")}
      </motion.span>

      <div ref={rowRef} className="flex w-full justify-center">
      <div
        data-testid="dice-row"
        className={`flex items-center justify-center ${oneRow ? "flex-nowrap" : "flex-wrap"}`}
        style={{ gap: shortScreen ? CONTEST_DIE_GAP_SHORT : CONTEST_DIE_GAP }}
      >
        {currentRolls.map((roll) => {
          const isWinner = roll.playerId === winner;
          return (
            // Keyed by round+seat so advancing a round remounts the die → it
            // physically rerolls (new 3D throw) for the tied group.
            <motion.div
              key={`${roundIndex}-${roll.playerId}`}
              className={`flex flex-col items-center ${shortScreen ? "gap-1.5" : "gap-3"}`}
              style={{ maxWidth: oneRow ? slot : undefined }}
              initial={{ opacity: 0, y: 8 }}
              animate={{
                opacity: revealed && !isWinner ? 0.45 : 1,
                y: 0,
                scale: revealed ? (isWinner ? 1.06 : 0.94) : 1,
              }}
              transition={{ type: "spring", stiffness: 260, damping: 22 }}
            >
              <span
                className={`text-center font-bold uppercase tracking-wide transition-colors ${shortScreen ? "text-sm" : "text-base"} ${oneRow ? "max-w-full truncate" : "text-balance"}`}
                style={{ color: revealed && isWinner ? `rgb(${GOLD})` : "#cbd5e1" }}
              >
                {playerLabel(roll.playerId)}
              </span>
              <DieFace
                animate={animate}
                accent={revealed && isWinner ? GOLD : NEUTRAL}
                emphasize={revealed && isWinner}
                value={roll.value}
                size={size}
                onSettle={onDieSettle}
              >
                {(handleSettle) =>
                  animate ? (
                    <Suspense fallback={<DiePlaceholder label={String(roll.value)} size={size} />}>
                      <Dice3D
                        sides={payload.sides}
                        result={roll.value}
                        speedMultiplier={speedMultiplier}
                        size={size}
                        onSettle={handleSettle}
                      />
                    </Suspense>
                  ) : (
                    <DiePlaceholder label={String(roll.value)} size={size} />
                  )
                }
              </DieFace>
            </motion.div>
          );
        })}
      </div>
      </div>

      {/* Holds a one-line caption's height so the dice don't shift when it
          appears. A long name that wraps grows the row instead of spilling out.
          As wide as the overlay inside its gutters, the caption's line, even
          when three or four seats' dice run wider than a phone. */}
      <div className={`flex w-full items-center justify-center ${shortScreen ? "min-h-8" : "min-h-10"}`}>
        <AnimatePresence>
          {revealed && caption && (
            <motion.span
              ref={captionRef}
              className={`text-center text-balance font-extrabold uppercase tracking-wider ${shortScreen ? "text-2xl" : "text-4xl"}`}
              style={{
                color: `rgb(${GOLD})`,
                textShadow: `0 0 22px rgba(${GOLD},0.6), 0 2px 4px rgba(0,0,0,0.5)`,
              }}
              initial={{ opacity: 0, scale: 0.85, y: 6 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              transition={{ duration: 0.4, ease: [0.22, 1, 0.36, 1] }}
            >
              {caption}
            </motion.span>
          )}
        </AnimatePresence>
      </div>
    </div>
  );
}

/**
 * In-game rolls (CR 705 / dN rolls): one die per result, grouped (e.g. a
 * Krark's-Thumb double), with the same landing flourish but no winner framing.
 */
function InGameDice({
  payload,
  animate,
  speedMultiplier,
  onLanded,
}: {
  payload: Extract<DiceRollPayload, { kind: "die" }>;
  animate: boolean;
  speedMultiplier: number;
  onLanded: () => void;
}) {
  // Each die reports its own landing (a static face on mount), and the roll has
  // landed once the last one does, so no die is still tumbling at the close.
  const [settledCount, setSettledCount] = useState(0);
  const onDieSettle = useCallback(() => setSettledCount((count) => count + 1), []);
  const landed = settledCount >= payload.rolls.length;
  const { rowRef, size } = useFittedDieSize(payload.rolls.length, IN_GAME_DIE_GAP);

  useEffect(() => {
    if (landed) onLanded();
  }, [landed, onLanded]);

  return (
    <div ref={rowRef} className="flex w-full justify-center">
      <div
        data-testid="dice-row"
        className="relative flex flex-wrap items-end justify-center select-none"
        style={{ gap: IN_GAME_DIE_GAP }}
      >
        {payload.rolls.map((roll, i) => (
          <DieFace
            key={i}
            animate={animate}
            accent={roll.ignored ? IGNORED : NEUTRAL}
            ignored={roll.ignored}
            value={roll.value}
            size={size}
            onSettle={onDieSettle}
          >
            {(handleSettle) =>
              animate ? (
                <Suspense fallback={<DiePlaceholder label={String(roll.value)} size={size} />}>
                  <Dice3D
                    sides={roll.sides ?? payload.sides}
                    result={roll.value}
                    speedMultiplier={speedMultiplier}
                    size={size}
                    onSettle={handleSettle}
                  />
                </Suspense>
              ) : (
                <DiePlaceholder label={String(roll.value)} size={size} />
              )
            }
          </DieFace>
        ))}
      </div>
    </div>
  );
}

/** Space between in-game dice (Tailwind `gap-10`) and contest dice (`gap-8`). */
const IN_GAME_DIE_GAP = 40;
const CONTEST_DIE_GAP = 32;
/** The same gap on a short screen, where four dice must fit a phone's width. */
const CONTEST_DIE_GAP_SHORT = 12;
/** Room kept at a short row's ends for the winner's scale-up and glow. */
const SHORT_ROW_INSET = 24;
/** The smallest a die shrinks to; a row narrower than that many dice wraps. */
const MIN_FITTED_DIE_SIZE = 56;

/**
 * The edge length for `count` dice set `gap` px apart in a row as wide as the
 * element `rowRef` names (the roll's column, inside the board's edges). The
 * dice keep their full size whenever the row fits, and shrink only as far as
 * the row needs to fit, never below `MIN_FITTED_DIE_SIZE` (past that the row
 * wraps). Before the row is measured, and where layout reports no width, the
 * dice keep their full size.
 */
function useFittedDieSize(count: number, gap: number, inset = 0) {
  const rowRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState<number | null>(null);
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row) return;
    const measure = () => setWidth(row.clientWidth > 0 ? row.clientWidth : null);
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(row);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, []);
  const slot = width === null || count === 0
    ? undefined
    : Math.floor((width - inset - gap * (count - 1)) / count);
  return { rowRef, size: Math.max(MIN_FITTED_DIE_SIZE, Math.min(DIE_SIZE, slot ?? DIE_SIZE)), slot };
}

/**
 * Wraps a single die/coin and plays a landing flourish the moment it settles: a
 * scale "pop", an expanding accent ring, and a soft radial flash. `emphasize`
 * adds a lingering glow, for the contest winner or a landed coin's result.
 * `ignored` dims a dropped die (roll-2-drop-lowest) and strikes its badge while
 * still showing its value.
 * The die is supplied as a render prop so the wrapper can hand its settle
 * callback to whichever 3D child (Dice3D / Coin3D) it renders; the static
 * fallback settles on mount instead.
 */
function DieFace({
  children,
  animate,
  accent,
  emphasize = false,
  ignored = false,
  value,
  size = DIE_SIZE,
  onSettle,
}: {
  children: (handleSettle: () => void) => ReactNode;
  animate: boolean;
  accent: string;
  emphasize?: boolean;
  /** A dropped die: dimmed with a struck badge, value still visible. */
  ignored?: boolean;
  /** When set, a numeric result badge pops in below the die as it lands. */
  value?: number;
  /** Edge length of the face; the caller may shrink it for a short column. */
  size?: number;
  onSettle?: () => void;
}) {
  const { t } = useTranslation();
  // Static fallbacks never fire a 3D `onSettle`, so they start settled.
  const [settled, setSettled] = useState(!animate);
  const handleSettle = useCallback(() => {
    setSettled(true);
    onSettle?.();
  }, [onSettle]);

  // The static fallback has no settle event of its own — register it once so a
  // parent counting settles (the contest winner reveal) still reaches its total.
  useEffect(() => {
    if (!animate) onSettle?.();
  }, [animate, onSettle]);

  return (
    <motion.div
      className="relative flex flex-col items-center gap-2"
      animate={settled ? { scale: [1, 1.14, 1] } : { scale: 1 }}
      transition={{ duration: 0.36, ease: [0.34, 1.56, 0.64, 1] }}
    >
      <div
        className={`relative rounded-2xl${ignored ? " opacity-60 saturate-50" : ""}`}
        style={{ width: size, height: size }}
      >
        {/* Lingering glow for the emphasized die (the contest winner, a landed coin). */}
        {emphasize && (
          <motion.div
            data-testid="die-emphasis"
            className="absolute -inset-1 rounded-2xl pointer-events-none"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            transition={{ duration: 0.4 }}
            style={{
              boxShadow: `0 0 30px 6px rgba(${accent},0.55)`,
              outline: `2px solid rgba(${accent},0.7)`,
            }}
          />
        )}

        {/* Settle flourish: expanding ring + radial flash, one-shot. */}
        {settled && animate && (
          <>
            <motion.div
              className="absolute inset-0 rounded-2xl pointer-events-none"
              initial={{ opacity: 0.85, scale: 0.65 }}
              animate={{ opacity: 0, scale: 1.7 }}
              transition={{ duration: 0.6, ease: "easeOut" }}
              style={{ border: `2px solid rgba(${accent},0.8)` }}
            />
            <motion.div
              className="absolute inset-0 rounded-2xl pointer-events-none"
              initial={{ opacity: 0.55, scale: 0.8 }}
              animate={{ opacity: 0, scale: 1.35 }}
              transition={{ duration: 0.45, ease: "easeOut" }}
              style={{ background: `radial-gradient(circle, rgba(${accent},0.5), transparent 70%)` }}
            />
          </>
        )}

        <div className="relative h-full w-full">{children(handleSettle)}</div>
      </div>

      {/* Result badge: the engine's rolled value, revealed as the die lands so
          the outcome is legible without reading the cluttered polyhedron face.
          A dropped (ignored) die keeps its value struck through with an
          "Ignored" caption so players see what the lowest roll was. */}
      {value != null && (
        <AnimatePresence>
          {settled && (
            <motion.span
              className={`min-w-9 rounded-md px-2 py-0.5 text-center text-xl font-extrabold tabular-nums${
                ignored ? " line-through decoration-2" : ""
              }`}
              initial={{ opacity: 0, scale: 0.6, y: -4 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0 }}
              transition={{ type: "spring", stiffness: 320, damping: 18 }}
              style={{
                color: `rgb(${accent})`,
                backgroundColor: `rgba(${accent},0.12)`,
                border: `1px solid rgba(${accent},0.4)`,
              }}
            >
              {value}
            </motion.span>
          )}
        </AnimatePresence>
      )}
      {ignored && settled && (
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-500">
          {t("diceRoll.ignoredDie")}
        </span>
      )}
    </motion.div>
  );
}

/** Static stand-in for the 3D die: the result face as plain text. Used as the
 *  Suspense fallback while `three` loads, and as the reduced-motion / no-WebGL
 *  presentation. */
function DiePlaceholder({ label, size = DIE_SIZE }: { label: string; size?: number }) {
  return (
    <div
      className="flex h-full w-full items-center justify-center rounded-2xl bg-slate-800/90 font-extrabold text-slate-100"
      style={{ fontSize: size * 0.42 }}
    >
      {label}
    </div>
  );
}

/** The static stand-in used as a `safeLazy` fallback: shows the result and
 *  reports settled on mount, since there is no 3D animation to wait for. */
function SettledPlaceholder({
  label,
  size = DIE_SIZE,
  onSettle,
}: {
  label: string;
  size?: number;
  onSettle?: () => void;
}) {
  useEffect(() => {
    onSettle?.();
  }, [onSettle]);
  return <DiePlaceholder label={label} size={size} />;
}

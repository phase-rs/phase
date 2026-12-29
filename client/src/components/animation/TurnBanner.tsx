import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { motion, AnimatePresence, useReducedMotion, type AnimationDefinition } from "framer-motion";
import { useTranslation } from "react-i18next";

import { turnBannerPaint } from "../../animation/phasingCues";
import { TURN_BANNER_FADE_MS } from "../../animation/types";
import { usePlayerId } from "../../hooks/usePlayerId";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { BANNER_TITLE_GUTTERS, fitScaleFor, useBannerTitleFit } from "./bannerTitle";

/** The smallest the 48px (`text-5xl`) title shrinks to before it wraps instead. */
const TITLE_MINIMUM_REM = 1.75;

/** The scale the headline punches in from, at most: a name that would outgrow the board at it starts smaller. */
const PUNCH_IN_SCALE = 1.6;

/**
 * Cinematic turn banner — dramatic horizontal sweep with glowing text,
 * decorative lines, and light rays. Mimics MTG Arena-style turn transitions.
 *
 * Self-contained: reads showTurnBanner / turnBannerText from the UI store.
 * Triggered via uiStore.flashTurnBanner().
 */
export function TurnBanner() {
  const { t } = useTranslation();
  const playerId = usePlayerId();
  const showTurnBanner = useUiStore((s) => s.showTurnBanner);
  const turnBannerText = useUiStore((s) => s.turnBannerText);
  const turnBannerNumber = useUiStore((s) => s.turnBannerNumber);
  const isYourTurn = useUiStore((s) => s.turnBannerIsYours);
  const startingRoll = useUiStore((s) => s.diceRoll?.context === "startingPlayer");
  const choosingHand = useGameStore(
    (s) => s.waitingFor?.type === "MulliganDecision" || s.waitingFor?.type === "OpeningHandBottomCards"
      || (s.waitingFor?.type === "CompanionReveal" && s.waitingFor.data.player === playerId),
  );
  const shouldReduceMotion = useReducedMotion();
  const fitTitle = useBannerTitleFit(turnBannerText, TITLE_MINIMUM_REM);

  // The headline's punch-in starts at the largest scale, up to PUNCH_IN_SCALE, at which it still fits the board's
  // line, so a long name's punch-in starts smaller and the headline never leaves the board. Measured once the
  // title is mounted and fitted (the fit hook above runs first), before it paints; 1 until then and with no title.
  const [titleElement, setTitleElement] = useState<HTMLElement | null>(null);
  const titleRef = useCallback((element: HTMLElement | null) => {
    fitTitle(element);
    setTitleElement(element);
  }, [fitTitle]);
  const [punchInScale, setPunchInScale] = useState(1);
  useLayoutEffect(() => {
    setPunchInScale(titleElement ? fitScaleFor(titleElement, PUNCH_IN_SCALE) : 1);
  }, [titleElement, turnBannerText]);

  // Reserve on show; release when the root fades, even if descendants are
  // still exiting. Unmount also releases if the fade never completes.
  const suppressed = startingRoll || choosingHand;
  const bannerRoot = useRef<HTMLDivElement | null>(null);
  const bannerRef = useCallback((node: HTMLDivElement | null) => {
    bannerRoot.current = node;
    turnBannerPaint.setState(node !== null, true);
  }, []);
  const onBannerAnimationComplete = (played: AnimationDefinition) => {
    if (typeof played === "object" && "opacity" in played && played.opacity === 0
        && !useUiStore.getState().showTurnBanner) {
      turnBannerPaint.setState(false, true);
    }
  };
  useLayoutEffect(() => {
    if (suppressed) return;
    const unsubscribe = useUiStore.subscribe((state, previous) => {
      if (state.showTurnBanner !== previous.showTurnBanner) {
        turnBannerPaint.setState(state.showTurnBanner || bannerRoot.current !== null, true);
      }
    });
    return () => {
      unsubscribe();
      turnBannerPaint.setState(false, true);
    };
  }, [suppressed]);

  // Opening screens own the centre, including while an old banner would exit.
  if (suppressed) return null;

  const colors = isYourTurn
    ? {
        primary: "#fbbf24",
        glow: "rgba(251, 191, 36, 0.7)",
        glowStrong: "rgba(251, 191, 36, 0.9)",
        line: "rgba(251, 191, 36, 0.6)",
        lineFade: "rgba(251, 191, 36, 0)",
        bg: "rgba(120, 80, 0, 0.25)",
        ray: "rgba(251, 191, 36, 0.08)",
      }
    : {
        primary: "#94a3b8",
        glow: "rgba(148, 163, 184, 0.5)",
        glowStrong: "rgba(148, 163, 184, 0.7)",
        line: "rgba(148, 163, 184, 0.4)",
        lineFade: "rgba(148, 163, 184, 0)",
        bg: "rgba(51, 65, 85, 0.2)",
        ray: "rgba(148, 163, 184, 0.06)",
      };

  if (shouldReduceMotion) {
    return (
      <AnimatePresence>
        {showTurnBanner && (
          <motion.div
            data-yours={isYourTurn}
            className="turn-banner fixed inset-0 z-50 flex items-center justify-center pointer-events-none pl-[var(--game-board-left,0px)] pr-[var(--game-board-right,0px)]"
            ref={bannerRef}
            role="status"
            aria-live="polite"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            onAnimationComplete={onBannerAnimationComplete}
            transition={{ duration: 0.2 }}
          >
            <div className="turn-banner__dim absolute inset-0 bg-black/50" />
            <div className={`relative flex w-full flex-col items-center select-none gap-8 ${BANNER_TITLE_GUTTERS}`}>
              {turnBannerNumber != null && (
                <span
                  className="turn-banner__number text-3xl font-bold tracking-[0.5em] uppercase"
                  style={{ color: colors.primary }}
                >
                  {t("turnBanner.turn", { number: turnBannerNumber })}
                </span>
              )}
              <span
                ref={titleRef}
                className="turn-banner__title text-center text-balance text-5xl font-extrabold tracking-wider"
                style={{ color: colors.primary }}
              >
                {turnBannerText}
              </span>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    );
  }

  return (
    <AnimatePresence>
      {showTurnBanner && (
        <motion.div
          data-yours={isYourTurn}
          className="turn-banner fixed inset-0 z-50 flex items-center justify-center pointer-events-none pl-[var(--game-board-left,0px)] pr-[var(--game-board-right,0px)]"
          ref={bannerRef}
          role="status"
          aria-live="polite"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onAnimationComplete={onBannerAnimationComplete}
          transition={{ duration: TURN_BANNER_FADE_MS / 1000 }}
        >
          {/* Dark overlay */}
          <motion.div
            className="turn-banner__dim absolute inset-0 bg-black/60"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.2 }}
          />

          {/* Horizontal light ray burst from center. The burst scales past its
              resting width, so it is clipped to the board column (the log docked
              beside it sits under this layer); the dimming above still covers
              the whole window. */}
          <div className="game-board-x pointer-events-none absolute inset-y-0 overflow-hidden">
            <motion.div
              className="turn-banner__rays absolute inset-0"
              style={{
                background: `radial-gradient(ellipse 120% 40% at 50% 50%, ${colors.ray}, transparent)`,
              }}
              initial={{ opacity: 0, scaleX: 0.3 }}
              animate={{ opacity: [0, 1, 0.7], scaleX: [0.3, 1.2, 1] }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.6, ease: "easeOut" }}
            />
          </div>

          {/* Banner band: spans the board column (the whole window with no log docked) and is as tall as the title, so the
              strip, lines and subtitle frame a long name that wraps instead of
              cutting through it. One line keeps the original geometry: 12px of
              padding around the 48px title puts each line 36px from the centre,
              and the strip reaches 4px past them. */}
          <div className={`turn-banner__band relative w-full py-3 ${BANNER_TITLE_GUTTERS}`}>
            {/* Banner strip background — horizontal bar */}
            <motion.div
              className="turn-banner__strip absolute left-0 right-0"
              style={{
                top: -4,
                bottom: -4,
                background: `linear-gradient(180deg, transparent, ${colors.bg} 30%, ${colors.bg} 70%, transparent)`,
              }}
              initial={{ scaleX: 0, opacity: 0 }}
              animate={{ scaleX: 1, opacity: 1 }}
              exit={{ scaleX: 0, opacity: 0 }}
              transition={{ duration: 0.35, ease: [0.22, 1, 0.36, 1] }}
            />

            {/* Top decorative line */}
            <motion.div
              className="turn-banner__line absolute left-0 right-0 top-0"
              style={{
                height: 2,
                background: `linear-gradient(90deg, ${colors.lineFade}, ${colors.line} 30%, ${colors.primary} 50%, ${colors.line} 70%, ${colors.lineFade})`,
              }}
              initial={{ scaleX: 0, opacity: 0 }}
              animate={{ scaleX: 1, opacity: 1 }}
              exit={{ scaleX: 0, opacity: 0 }}
              transition={{ duration: 0.4, ease: [0.22, 1, 0.36, 1], delay: 0.05 }}
            />

            {/* Bottom decorative line */}
            <motion.div
              className="turn-banner__line absolute left-0 right-0 bottom-0"
              style={{
                height: 2,
                background: `linear-gradient(90deg, ${colors.lineFade}, ${colors.line} 30%, ${colors.primary} 50%, ${colors.line} 70%, ${colors.lineFade})`,
              }}
              initial={{ scaleX: 0, opacity: 0 }}
              animate={{ scaleX: 1, opacity: 1 }}
              exit={{ scaleX: 0, opacity: 0 }}
              transition={{ duration: 0.4, ease: [0.22, 1, 0.36, 1], delay: 0.05 }}
            />

            {/* Diamond accent — left */}
            <motion.div
              className="turn-banner__diamond absolute"
              style={{
                width: 10,
                height: 10,
                top: "calc(50% - 5px)",
                left: "calc(50% - 160px)",
                background: colors.primary,
                transform: "rotate(45deg)",
                boxShadow: `0 0 12px ${colors.glow}`,
              }}
              initial={{ opacity: 0, scale: 0 }}
              animate={{ opacity: [0, 1, 0.8], scale: [0, 1.2, 1] }}
              exit={{ opacity: 0, scale: 0 }}
              transition={{ duration: 0.3, delay: 0.2 }}
            />

            {/* Diamond accent — right */}
            <motion.div
              className="turn-banner__diamond absolute"
              style={{
                width: 10,
                height: 10,
                top: "calc(50% - 5px)",
                left: "calc(50% + 150px)",
                background: colors.primary,
                transform: "rotate(45deg)",
                boxShadow: `0 0 12px ${colors.glow}`,
              }}
              initial={{ opacity: 0, scale: 0 }}
              animate={{ opacity: [0, 1, 0.8], scale: [0, 1.2, 1] }}
              exit={{ opacity: 0, scale: 0 }}
              transition={{ duration: 0.3, delay: 0.2 }}
            />

            {/* Turn N subtitle: rides 38px above the band, so it stays clear of
                the top line however many lines the title takes, without pushing
                the title off-centre. */}
            {turnBannerNumber != null && (
              <motion.span
                className="turn-banner__number absolute inset-x-0 bottom-full mb-[38px] text-center text-3xl font-bold tracking-[0.5em] uppercase select-none"
                style={{
                  color: colors.primary,
                  textShadow: `0 0 16px ${colors.glow}, 0 0 32px ${colors.glowStrong}, 0 2px 4px rgba(0,0,0,0.6)`,
                }}
                initial={{ opacity: 0, y: -16, scale: 0.9 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                exit={{ opacity: 0, y: -16, scale: 0.95 }}
                transition={{ duration: 0.4, ease: [0.22, 1, 0.36, 1], delay: 0.18 }}
              >
                {t("turnBanner.turn", { number: turnBannerNumber })}
              </motion.span>
            )}

            {/* Banner text — scales in with punch. Keyed by its text: a turn that replaces a banner still on screen
                enters afresh, scale and fade together, from the scale measured for the new text (the fade's
                keyframes are the same for every text, so without the key only the scale would replay). */}
            <motion.span
              key={turnBannerText}
              ref={titleRef}
              className="turn-banner__title relative block text-center text-balance text-5xl font-extrabold tracking-[0.2em] uppercase select-none"
              style={{
                color: colors.primary,
                textShadow: `0 0 20px ${colors.glow}, 0 0 40px ${colors.glow}, 0 0 60px ${colors.glowStrong}, 0 2px 4px rgba(0,0,0,0.5)`,
              }}
              initial={{ opacity: 0, scale: 1, y: 0 }}
              animate={{ opacity: [0, 1, 1], scale: [punchInScale, 0.95, 1], y: 0 }}
              exit={{ opacity: 0, scale: 0.9, y: 10 }}
              transition={{
                duration: 0.45,
                ease: [0.22, 1, 0.36, 1],
                delay: 0.08,
              }}
            >
              {turnBannerText}
            </motion.span>

            {/* Center glow pulse behind text */}
            <motion.div
              className="turn-banner__glow absolute"
              style={{
                width: 300,
                height: 60,
                top: "calc(50% - 30px)",
                left: "calc(50% - 150px)",
                borderRadius: "50%",
                background: `radial-gradient(ellipse, ${colors.glow}, transparent 70%)`,
                filter: "blur(8px)",
              }}
              initial={{ opacity: 0 }}
              animate={{ opacity: [0, 0.6, 0.3, 0.5] }}
              exit={{ opacity: 0 }}
              transition={{ duration: 1.2, ease: "easeOut" }}
            />
          </div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

import { useEffect, useLayoutEffect, useRef, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { ManaCost } from "../../adapter/types.ts";
import { CARD_CARRY_LIFT, CARD_CARRY_SCALE_GAIN } from "../../animation/cardCarry.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { COMMANDER_ARM_PX } from "../../game/cardGesture/release.ts";
import { useCommanderCastStore, type CommanderCastLook, type CommanderCastBurstState } from "../../stores/commanderCastStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { screenScale } from "../../utils/screenScale.ts";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";

const GROW_RATIO = CARD_CARRY_LIFT * CARD_CARRY_SCALE_GAIN / 2;
const GUIDE_FADE_EASE: [number, number, number, number] = [0.4, 0, 0.2, 1];
const SOFT_SIDES = "linear-gradient(90deg, transparent, #000 28%, #000 72%, transparent)";
const SIGIL = "radial-gradient(circle, transparent 44%, #000 44.7%, #000 46.7%, transparent 47.3%, transparent 48%, #000 48.7%, transparent 49.3%)";
const PALETTES = {
  commander: { rgb: "251,191,36", solid: "#fbbf24", pale: "#fef3c7", box: "120,53,15", ink: "#1c1002" },
  signature: { rgb: "192,132,252", solid: "#c084fc", pale: "#f3e8ff", box: "76,29,149", ink: "#17072b" },
  blocked: { rgb: "232,160,168", solid: "#e8a0a8", pale: "#ffe4e6", box: "99,35,48", ink: "#2b0a10" },
} as const;

interface CommanderCastAffordanceProps {
  active: boolean;
  armed: boolean;
  allowed: boolean;
  look: CommanderCastLook;
  cost: ManaCost | undefined;
  tax: number;
  calm: boolean;
}

/** Stationary furniture. The gesture and engine action, not this line, decide release. */
export function CommanderCastAffordance({ active, armed, allowed, look, cost, tax, calm }: CommanderCastAffordanceProps) {
  const pace = usePreferencesStore((s) => s.animationSpeedMultiplier * s.pacingMultipliers.effects);
  const { t } = useTranslation("game");
  const guideRef = useRef<HTMLDivElement>(null);
  const hintRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const guide = guideRef.current;
    const frame = guide?.parentElement;
    const hint = hintRef.current;
    if (!active || !guide || !frame || !hint) return;
    const viewport = window.visualViewport;
    const board = frame.closest("[data-corner-column]") ?? document.querySelector("[data-corner-column]");
    const place = () => {
      const card = frame.getBoundingClientRect();
      const bounds = board?.getBoundingClientRect();
      const viewLeft = viewport?.offsetLeft ?? 0;
      const viewTop = viewport?.offsetTop ?? 0;
      const viewRight = viewLeft + (viewport?.width ?? window.innerWidth);
      const viewBottom = viewTop + (viewport?.height ?? window.innerHeight);
      const left = Math.max(viewLeft, bounds?.width ? bounds.left : viewLeft);
      const right = Math.min(viewRight, bounds?.width ? bounds.right : viewRight);
      const grow = calm ? 0 : card.height * GROW_RATIO;
      const room = Math.max(0, Math.min(card.left - left, right - card.right));
      guide.style.setProperty("--commander-grow", `${grow}px`);
      guide.style.setProperty("--commander-room", `${room}px`);
      hint.style.maxWidth = `${Math.max(0, right - left - 16)}px`;
      const preferRight = card.left + card.width / 2 < (left + right) / 2;
      const x = preferRight ? card.right + 30 : card.left - hint.offsetWidth - 30;
      const y = card.top - COMMANDER_ARM_PX - grow - 22;
      hint.style.left = `${Math.max(left + 8, Math.min(x, right - 8 - hint.offsetWidth)) - card.left}px`;
      hint.style.top = `${Math.max(viewTop + 8, Math.min(y, viewBottom - 8 - hint.offsetHeight)) - card.top}px`;
    };
    place();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    observer?.observe(frame);
    observer?.observe(hint);
    if (board) observer?.observe(board);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    viewport?.addEventListener("resize", place);
    viewport?.addEventListener("scroll", place);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      viewport?.removeEventListener("resize", place);
      viewport?.removeEventListener("scroll", place);
    };
  }, [active, armed, allowed, calm, cost, look, tax, t]);

  const palette = PALETTES[allowed ? look : "blocked"];
  const ready = armed && allowed;
  const duration = calm ? 0 : 0.15 * pace;
  const width = "min(178%, calc(100% + 2 * var(--commander-room, 0px)))";
  const top = `calc(-${COMMANDER_ARM_PX}px - var(--commander-grow, 0px))`;
  return (
    <AnimatePresence>
      {active && (
        <motion.div
          ref={guideRef}
          aria-hidden
          data-commander-cast-affordance={look}
          data-armed={armed || undefined}
          data-blocked={!allowed || undefined}
          // Keep the hint and chevrons in the lane's stacking context even at
          // full opacity, below the card button that paints after this layer.
          className="pointer-events-none absolute inset-0 z-0"
          initial={{ opacity: calm ? 1 : 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration }}
        >
          {look === "commander" ? (
            <div
              data-testid="commander-cast-column"
              className="absolute bottom-0 left-1/2 -translate-x-1/2"
              style={{
                width,
                top: `calc(${top} - 28px)`,
                background: `linear-gradient(0deg, rgba(${palette.rgb},.32), rgba(${palette.rgb},.1) 60%, transparent), linear-gradient(0deg, #080c188c, #080c1859 65%, transparent)`,
                maskImage: SOFT_SIDES,
              }}
            />
          ) : (
            <div
              data-testid="commander-cast-sigil"
              className="absolute -bottom-[15%] left-1/2 aspect-square -translate-x-1/2 rounded-full"
              style={{
                width,
                background: `conic-gradient(rgba(${palette.rgb},.95) calc(var(--commander-cast-progress, 0) * 360deg), rgba(${palette.rgb},.16) 0)`,
                maskImage: SIGIL,
                filter: ready ? `drop-shadow(0 0 8px ${palette.solid})` : undefined,
              }}
            />
          )}
          <motion.div
            data-testid="commander-cast-line"
            className="absolute left-1/2 -translate-x-1/2 border-t-2 border-dashed"
            initial={false}
            animate={{ opacity: ready && !calm ? 0 : 1 }}
            transition={{ duration, ease: GUIDE_FADE_EASE }}
            style={{
              top,
              width: "min(250%, calc(100% + 2 * var(--commander-room, 0px)))",
              borderColor: `rgba(${palette.rgb},.75)`,
              maskImage: SOFT_SIDES,
            }}
          />
          {look === "commander" ? (
            <motion.div
              data-testid="commander-cast-chevrons"
              className="absolute left-1/2 z-20 w-4 -translate-x-1/2"
              initial={false}
              animate={{ opacity: ready ? 0 : 1 }}
              transition={{ duration, ease: GUIDE_FADE_EASE }}
              style={{ top: -COMMANDER_ARM_PX / 2 - 34 }}
            >
              {[0, 1, 2].map((i) => (
                <i
                  key={i}
                  className={`my-[-3px] block h-4 w-4 rotate-45 border-l-[3px] border-t-[3px] ${calm || !allowed ? "" : "commander-cast-rise"}`}
                  style={{ borderColor: palette.solid, animationDuration: `${pace}s`, animationDelay: `${i * 0.12 * pace}s`, filter: `drop-shadow(0 0 4px ${palette.solid})` }}
                />
              ))}
            </motion.div>
          ) : !calm && allowed && Array.from({ length: 9 }, (_, i) => (
            <i
              key={i}
              data-testid="commander-cast-mote"
              className="commander-cast-mote absolute h-[5px] w-[5px] rounded-full"
              style={{
                left: `${20 + i * 7}%`, bottom: `${15 + ((i * 29) % 45)}%`,
                "--dx": `${((i % 3) - 1) * 14}px`,
                background: palette.pale, boxShadow: `0 0 9px 2px ${palette.solid}`,
                animationDuration: `${(armed ? 600 : 1100) * pace}ms`, animationDelay: `${i * 130 * pace}ms`,
              } as CSSProperties}
            />
          ))}
          <motion.div
            ref={hintRef}
            data-testid="commander-cast-hint"
            initial={{ x: calm ? 0 : -6 }}
            animate={{ x: 0 }}
            transition={{ duration }}
            className="absolute z-20 w-max break-words rounded-[9px] border px-3 py-1.5 font-semibold"
            style={{
              background: armed ? palette.solid : `rgba(${palette.box},.86)`,
              color: armed ? palette.ink : palette.pale,
              borderColor: `rgba(${palette.rgb},.35)`,
              fontSize: "calc(13px * var(--screen-scale, 1))",
            }}
          >
            {!allowed ? t("zone.cannotCastNow") : armed ? t("zone.releaseToCast") : t("zone.dragUpToCast")}
            <small className="block font-medium opacity-75">
              {armed || !allowed ? (
                <>
                  {cost && <ManaCostPips cost={cost} isReduced={false} size="2xs" className="inline-flex align-middle" />}
                  {tax > 0 && <> {cost
                    ? t(look === "signature" ? "zone.withCommandTax" : "zone.withCommanderTax")
                    : t("zone.tax", { tax })}</>}
                </>
              ) : t(look === "signature" ? "zone.signatureSpell" : "zone.commander")}
            </small>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

function CommanderCastBurst({ burst, remove }: { burst: CommanderCastBurstState; remove: (key: number) => void }) {
  const pace = usePreferencesStore((s) => s.animationSpeedMultiplier * s.pacingMultipliers.effects);
  const round = burst.look === "signature";
  const diameter = round ? 100 * screenScale() : 0;
  const duration = (round ? 0.56 : 0.42) * pace;
  const color = PALETTES[burst.look].solid;
  return createPortal(
    <motion.span
      aria-hidden
      data-testid="commander-cast-burst"
      data-look={burst.look}
      className="pointer-events-none fixed"
      initial={{ opacity: 0.9, scale: 1 }}
      animate={{ opacity: 0, scale: round ? 2.6 : 1.7 }}
      transition={{ duration, ease: [0.3, 0.7, 0.3, 1] }}
      onAnimationComplete={() => remove(burst.key)}
      style={{
        left: round ? burst.left + (burst.width - diameter) / 2 : burst.left,
        top: round ? burst.top + (burst.height - diameter) / 2 : burst.top,
        width: round ? diameter : burst.width,
        height: round ? diameter : burst.height,
        border: `2px solid ${color}`,
        borderRadius: round ? "50%" : 8,
        boxShadow: round ? `0 0 18px ${color}` : undefined,
        zIndex: GAME_Z.floatingOverlay,
      }}
    />,
    document.body,
  );
}

export function CommanderCastBurstLayer() {
  const bursts = useCommanderCastStore((s) => s.bursts);
  const remove = useCommanderCastStore((s) => s.remove);
  const clear = useCommanderCastStore((s) => s.clear);
  const reduced = useReducedMotion();
  const speed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  useLayoutEffect(() => {
    clear();
    const unsubscribe = useGameStore.subscribe((next, previous) => {
      if (
        next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.pendingUndoId !== previous.pendingUndoId
        || next.rewindCount !== previous.rewindCount
      ) clear();
    });
    return () => {
      unsubscribe();
      clear();
    };
  }, [clear]);
  useEffect(() => {
    if (reduced || speed <= 0) clear();
  }, [clear, reduced, speed]);
  if (reduced || speed <= 0 || typeof document === "undefined") return null;
  return bursts.map((burst) => <CommanderCastBurst key={burst.key} burst={burst} remove={remove} />);
}

import { motion, useReducedMotion } from "framer-motion";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { lifePopOwnsStep } from "../../animation/lifePop.ts";
import { lifeChangeImpactDelayMs } from "../../animation/types.ts";
import {
  formatLifeReadout,
  lifeReadoutTitle,
  lifeTierClass,
} from "../../hooks/useDisplayedLife.ts";
import { useLifeBarModel } from "../../hooks/useLifeBar.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { damageCauseState } from "../animation/cardVfx/cardVfxSpecs.ts";
import { HordeClockReadout } from "./HordeClockReadout.tsx";

interface LifeTotalProps {
  playerId: number;
  size?: "sm" | "default" | "lg";
  hideLabel?: boolean;
  /** This readout is the seat's HUD readout, which pops each change amount. A
   *  second copy elsewhere (a correction panel) must not. */
  pop?: boolean;
}

export function LifeTotal({ playerId, size = "default", hideLabel = false, pop: popsAmount = false }: LifeTotalProps) {
  const { t } = useTranslation("game");
  const { readout, model, startingLife } = useLifeBarModel(playerId);
  const life = formatLifeReadout(readout);
  // Engine-derived: this seat has no life total (the Horde). Never inferred from
  // format/archenemy on the client — the engine publishes the fact.
  const hasNoLifeTotal = useGameStore(
    (s) => s.gameState?.players[playerId]?.has_no_life_total ?? false,
  );
  // Engine-derived: this seat shares a life pool with its teammates, so the
  // number above is the team's total (CR 810.9a), not one seat's shard. The
  // engine's `shared_life` sides are the authority — never inferred from
  // format or teammate count on the client.
  const sharesLife = useGameStore(
    (s) => s.gameState?.derived?.shared_life?.some((side) => side.members.includes(playerId)) ?? false,
  );
  const activeStep = useAnimationStore((s) => s.activeStep);
  const [flashColor, setFlashColor] = useState<"red" | "green" | null>(null);
  // Mock-up `.pop`: the engine's change amount floats up from the number.
  // Display only: it is the event's own amount, never a second life total.
  const [pop, setPop] = useState<{ amount: number; key: number } | null>(null);
  const reducedMotion = useReducedMotion();
  const flashTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const pace = usePresentationPace();
  const impactTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Engine-supplied totals are the sole authority for the displayed number —
  // the committed snapshot, or, while its animation is still playing, the
  // `LifeChanged.new_total` of a hit that has already landed (`useDisplayedLife`).
  // Events only provide presentation feedback here (flash timing/color); an
  // amount must never be accumulated into a second client-side life total.
  // Flash timer is managed via ref — returning it from this effect would cancel
  // the flash when activeStep advances to the next step.
  useEffect(() => {
    if (!activeStep) return;
    const mine = activeStep.effects.filter(
      (candidate) => candidate.event.type === "LifeChanged" && candidate.event.data.player_id === playerId,
    );
    // The engine also reports a zero-valued LifeChanged (CR 119.9: gaining 0
    // life is no life-gain event); it must not stand in for a real change in
    // the same step.
    const effect = mine.find((candidate) => candidate.event.type === "LifeChanged" && candidate.event.data.amount !== 0)
      ?? mine[0];
    if (effect?.event.type === "LifeChanged") {
      const lifeEvent = effect.event;

      const flashLifeChange = () => {
        setFlashColor(lifeEvent.data.amount < 0 ? "red" : "green");
        if (flashTimerRef.current) clearTimeout(flashTimerRef.current);
        flashTimerRef.current = setTimeout(() => setFlashColor(null), 400);
        if (popsAmount && !reducedMotion && lifeEvent.data.amount !== 0 && lifePopOwnsStep(activeStep.effects, playerId)) {
          setPop((previous) => ({ amount: lifeEvent.data.amount, key: (previous?.key ?? 0) + 1 }));
        }
      };

      // Same delay the overlay records the new total on, so the flash and the
      // number it is flashing about land together.
      const impactDelay = lifeChangeImpactDelayMs(effect, activeStep.effects, playerId, damageCauseState());
      if (impactDelay > 0) {
        impactTimerRef.current = setTimeout(flashLifeChange, impactDelay * pace);
      } else {
        flashLifeChange();
      }
    }

    return () => {
      if (impactTimerRef.current) {
        clearTimeout(impactTimerRef.current);
        impactTimerRef.current = null;
      }
    };
  }, [activeStep, playerId, pace, reducedMotion, popsAmount]);

  const colorClass = model?.numberColorHex ? "" : lifeTierClass(readout, startingLife);
  const numberColor = model?.numberColorHex ?? null;
  const title = lifeReadoutTitle(t, readout);
  // Above the starting total the accessible name states the surplus; the bar is
  // decorative and the number never grows a "+N" label.
  const surplusLabel =
    model && model.surplus > 0
      ? t("lifeTotal.surplus", { life, surplus: model.surplus })
      : undefined;

  const flashBg =
    flashColor === "red"
      ? "bg-red-500/30"
      : flashColor === "green"
        ? "bg-green-500/30"
        : "bg-transparent";
  const sizeClass = size === "lg"
    ? "text-lg lg:text-2xl"
    : size === "sm"
      ? "text-sm lg:text-base"
      : "text-base lg:text-lg";

  // A seat with no life total (the Horde) has no life worth showing: damage and
  // life loss are redirected into milling, and it loses when its libraries are
  // empty AND it controls no creatures. Render the shared defeat-clock (always
  // labeled, so the count can't be mistaken for a life total) instead of a life
  // total frozen at its starting value. Placed after every hook so the rules
  // of hooks hold. `hideLabel` only applies to normal seats — the Horde clock
  // always keeps its label, since a bare number reads as "0 life".
  if (hasNoLifeTotal) {
    return <HordeClockReadout playerId={playerId} size={size} />;
  }

  return (
    <div
      className={`relative flex items-baseline ${size === "sm" ? "gap-1" : "gap-2"}`}
      data-life-pop-host={popsAmount && !reducedMotion ? playerId : undefined}
    >
      {!hideLabel && <span className="text-xs text-slate-400">{t("lifeTotal.playerLabel", { seat: playerId + 1 })}</span>}
      <motion.span
        key={life}
        initial={{ scale: 1.3 }}
        animate={{ scale: 1 }}
        transition={{ duration: 0.2 }}
        title={surplusLabel ?? title}
        aria-label={surplusLabel ?? title}
        style={numberColor ? { color: numberColor } : undefined}
        className={`rounded-md px-1 py-0.5 font-bold tabular-nums transition-colors duration-400 ${size === "sm" ? "" : "lg:px-1.5"} ${sizeClass} ${colorClass} ${flashBg}`}
      >
        {life}
      </motion.span>
      {/* The amount is drawn by CSS from `data-pop`, so it is never part of the
          plate's text: the number's text stays the one displayed total. */}
      {pop ? (
        <span
          key={pop.key}
          aria-hidden
          data-testid="life-pop"
          data-pop={pop.amount > 0 ? `+${pop.amount}` : String(pop.amount)}
          className={`life-pop ${pop.amount < 0 ? "life-pop-loss" : "life-pop-gain"}`}
        />
      ) : null}
      {/* Shared-team indicator: two linked rings, so two equal totals read as
          one pool rather than coincidence (CR 810.9a). The engine lists the
          seat in `shared_life`; the glyph is decorative, the label is not. */}
      {sharesLife ? (
        <span
          title={t("lifeTotal.sharedTeam")}
          aria-label={t("lifeTotal.sharedTeam")}
          className="shrink-0 self-center text-slate-400"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth={2}
            strokeLinecap="round"
            className="h-3 w-3"
            aria-hidden="true"
          >
            <circle cx="9" cy="12" r="5" />
            <circle cx="15" cy="12" r="5" />
          </svg>
        </span>
      ) : null}
    </div>
  );
}

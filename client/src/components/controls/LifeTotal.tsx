import { motion } from "framer-motion";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { lifePopOwnsStep } from "../../animation/lifePop.ts";
import { landingOrder, stepLandings } from "../../animation/stepLandings.ts";
import type { StepEffect } from "../../animation/types.ts";
import {
  formatLifeReadout,
  lifeReadoutTitle,
  lifeTierClass,
} from "../../hooks/useDisplayedLife.ts";
import { useLifeBarModel } from "../../hooks/useLifeBar.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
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
  const { readout, model } = useLifeBarModel(playerId);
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
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const flashTimerRef = useRef<number | undefined>(undefined);
  // The pace the last flash landed at: its fade-out keeps it.
  const [flashPace, setFlashPace] = useState<number | null>(null);
  // A change that landed before this readout showed this seat (a switch to the
  // split board, or of the focused opponent, mid-step) is over: only a later
  // landing flashes here.
  const [shown, setShown] = useState(() => ({ playerId, since: landingOrder() }));
  if (shown.playerId !== playerId) {
    setShown({ playerId, since: landingOrder() });
    // The last seat's flash is not this one's: end it with no fade.
    setFlashColor(null);
    setFlashPace(0);
  }
  const shownSince = shown.since;
  const lastFlashedEffectRef = useRef<StepEffect | null>(null);

  const effectMultiplier = usePreferencesStore((s) => s.pacingMultipliers.effects);
  const effectPace = usePresentationPace() * effectMultiplier;
  // Reduced motion drops the scale pop only; the colour flash is not motion.
  const popDuration = reducedMotion ? 0 : 0.2 * effectPace;
  // Read through a ref when the hit lands, so moving the effects slider never
  // disturbs a landing still being waited for or a flash already running.
  const effectPaceRef = useRef(effectPace);
  effectPaceRef.current = effectPace;

  useEffect(() => () => {
    clearTimeout(flashTimerRef.current);
    // StrictMode replays effects on the same refs: let the replay flash again,
    // or the flash it already showed would keep no timer to end it.
    lastFlashedEffectRef.current = null;
  }, []);

  // Instant effects end a running flash, so slowing effects again cannot bring
  // it back.
  const instantEffects = effectPace <= 0;
  useEffect(() => {
    if (!instantEffects) return;
    clearTimeout(flashTimerRef.current);
    setFlashColor(null);
    setFlashPace(null);
  }, [instantEffects]);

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

      return stepLandings(activeStep.effects).whenLife(effect, (landedAt) => {
        if (lastFlashedEffectRef.current === effect) return;
        lastFlashedEffectRef.current = effect;
        const landedPace = effectPaceRef.current;
        if (landedPace > 0 && landedAt > shownSince) {
          setFlashColor(lifeEvent.data.amount < 0 ? "red" : "green");
          setFlashPace(landedPace);
          clearTimeout(flashTimerRef.current);
          flashTimerRef.current = window.setTimeout(() => setFlashColor(null), 400 * landedPace);
        }
        if (popsAmount && !reducedMotion && lifeEvent.data.amount !== 0 && lifePopOwnsStep(activeStep.effects, playerId)) {
          setPop((previous) => ({ amount: lifeEvent.data.amount, key: (previous?.key ?? 0) + 1 }));
        }
      });
    }
  }, [activeStep, playerId, reducedMotion, popsAmount, shownSince]);

  const colorClass = model?.numberColorHex ? "" : lifeTierClass(readout);
  const numberColor = model?.numberColorHex ?? null;
  const title = lifeReadoutTitle(t, readout);
  // Above the starting total the accessible name states the surplus; the bar is
  // decorative and the number never grows a "+N" label.
  const surplusLabel =
    model && model.surplus > 0
      ? t("lifeTotal.surplus", { life, surplus: model.surplus })
      : undefined;

  const flashBg =
    instantEffects
      ? "bg-transparent"
      : flashColor === "red"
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
      data-life-total={playerId}
      data-life-pop-host={popsAmount && !reducedMotion ? playerId : undefined}
    >
      {!hideLabel && <span className="text-xs text-slate-400">{t("lifeTotal.playerLabel", { seat: playerId + 1 })}</span>}
      <motion.span
        key={`life-total-${life}`}
        initial={popDuration > 0 ? { scale: 1.3 } : false}
        animate={{ scale: 1 }}
        transition={{ duration: popDuration }}
        title={surplusLabel ?? title}
        aria-label={surplusLabel ?? title}
        style={{
          transitionDuration: `${400 * (flashPace ?? effectPace)}ms`,
          // A shorter duration would not stop a fade already running.
          // (A flash pace of 0 marks a readout that has just changed seats.)
          ...(instantEffects || flashPace === 0 ? { transitionProperty: "none" } : {}),
          ...(numberColor ? { color: numberColor } : {}),
        }}
        className={`rounded-md px-1 py-0.5 font-bold tabular-nums transition-colors ${size === "sm" ? "" : "lg:px-1.5"} ${sizeClass} ${colorClass} ${flashBg}`}
      >
        {life}
      </motion.span>
      {/* The amount is drawn by CSS from `data-pop`, so it is never part of the
          plate's text: the number's text stays the one displayed total. */}
      {pop ? (
        <span
          key={`life-pop-${pop.key}`}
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

import { motion } from "framer-motion";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { lifeChangeImpactDelayMs, lifeChangeImpactEffect } from "../../animation/types.ts";
import {
  formatLifeReadout,
  lifeReadoutTitle,
  lifeTierClass,
  useDisplayedLife,
} from "../../hooks/useDisplayedLife.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { damageCauseState } from "../animation/cardVfx/cardVfxSpecs.ts";
import { HordeClockReadout } from "./HordeClockReadout.tsx";

interface LifeTotalProps {
  playerId: number;
  size?: "sm" | "default" | "lg";
  hideLabel?: boolean;
}

export function LifeTotal({ playerId, size = "default", hideLabel = false }: LifeTotalProps) {
  const { t } = useTranslation("game");
  const readout = useDisplayedLife(playerId);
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
  const flashTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Contact listeners outlive their step: a slam can land after the Director
  // has moved on. Each stops when its hit lands, a later total supersedes it,
  // or the readout unmounts.
  const contactListenersRef = useRef(new Set<() => void>());

  const pace = usePresentationPace();
  const effectMultiplier = usePreferencesStore((s) => s.pacingMultipliers.effects);
  const reduceMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const effectPace = pace * effectMultiplier;
  // Reduced motion drops the scale pop only; the colour flash is not motion.
  const popDuration = reduceMotion ? 0 : 0.2 * effectPace;
  // Read through a ref so moving the effects slider never reschedules a hit
  // that is already waiting to land.
  const effectPaceRef = useRef(effectPace);
  effectPaceRef.current = effectPace;

  useEffect(
    () => () => {
      if (flashTimerRef.current) clearTimeout(flashTimerRef.current);
      for (const stop of [...contactListenersRef.current]) stop();
    },
    [],
  );

  // Engine-supplied totals are the sole authority for the displayed number —
  // the committed snapshot, or, while its animation is still playing, the
  // `LifeChanged.new_total` of a hit that has already landed (`useDisplayedLife`).
  // Events only provide presentation feedback here (flash timing/color); an
  // amount must never be accumulated into a second client-side life total.
  // Flash timer is managed via ref — returning it from this effect would cancel
  // the flash when activeStep advances to the next step.
  useLayoutEffect(() => {
    if (!activeStep) return;
    for (const effect of activeStep.effects) {
      if (effect.event.type !== "LifeChanged") continue;
      const lifeEvent = effect.event;
      if (lifeEvent.data.player_id !== playerId) continue;

      const flashLifeChange = () => {
        const currentEffectPace = effectPaceRef.current;
        if (currentEffectPace <= 0) return;
        setFlashColor(lifeEvent.data.amount < 0 ? "red" : "green");
        if (flashTimerRef.current) clearTimeout(flashTimerRef.current);
        flashTimerRef.current = setTimeout(
          () => setFlashColor(null),
          400 * currentEffectPace,
        );
      };

      if (lifeEvent.data.new_total !== undefined
          && lifeChangeImpactEffect(effect, activeStep.effects, playerId)?.event.type === "DamageDealt") {
        // Subscribe before the overlay presents. The damage contact publishes
        // this specific life event with its number, including on a late frame
        // after the next step has started.
        const batch = activeStep.snapshotSeq;
        const order = effect.sourceEventOrder ?? 0;
        const listeners = contactListenersRef.current;
        const unsubscribe = useAnimationStore.subscribe((next, previous) => {
          if (next.displayedLife === previous.displayedLife) return;
          const landed = next.displayedLife?.eventOrders.get(playerId);
          if (!landed || landed === previous.displayedLife?.eventOrders.get(playerId)) return;
          if (landed.batch === batch && landed.order === order) flashLifeChange();
          // This hit landed, or a later one did and this one can no longer.
          if (landed.batch > batch || (landed.batch === batch && landed.order >= order)) stop();
        });
        const stop = () => {
          unsubscribe();
          listeners.delete(stop);
        };
        listeners.add(stop);
        return;
      }

      // Standalone changes, flurries and old peers without new_total use the
      // nominal beat delay; none reports a rendered player hit's life total.
      const impactDelay = lifeChangeImpactDelayMs(effect, activeStep.effects, playerId, damageCauseState());
      if (impactDelay > 0) {
        const timer = setTimeout(flashLifeChange, impactDelay * pace);
        return () => clearTimeout(timer);
      } else {
        flashLifeChange();
      }
      break;
    }
  }, [activeStep, playerId, pace]);

  const colorClass = lifeTierClass(readout);
  const title = lifeReadoutTitle(t, readout);

  const flashBg =
    effectPace <= 0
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
    <div className={`flex items-baseline ${size === "sm" ? "gap-1" : "gap-2"}`}>
      {!hideLabel && <span className="text-xs text-slate-400">{t("lifeTotal.playerLabel", { seat: playerId + 1 })}</span>}
      <motion.span
        key={life}
        initial={popDuration > 0 ? { scale: 1.3 } : false}
        animate={{ scale: 1 }}
        transition={{ duration: popDuration }}
        title={title}
        aria-label={title}
        style={{ transitionDuration: `${400 * effectPace}ms` }}
        className={`rounded-md px-1 py-0.5 font-bold tabular-nums transition-colors ${size === "sm" ? "" : "lg:px-1.5"} ${sizeClass} ${colorClass} ${flashBg}`}
      >
        {life}
      </motion.span>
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

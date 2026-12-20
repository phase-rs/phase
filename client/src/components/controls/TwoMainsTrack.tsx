import { useId, useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import type { Phase } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { PhaseIconFor } from "./phaseIcons.tsx";
import { getPhaseTooltip, usePhaseStopCycle } from "./PhaseStopBar.tsx";

const BEGINNING: Phase[] = ["Upkeep", "Draw"];
export const COMBAT_STEPS: Phase[] = [
  "BeginCombat",
  "DeclareAttackers",
  "DeclareBlockers",
  "CombatDamage",
  "EndCombat",
];
const ENDING: Phase[] = ["End", "Cleanup"];

/** The strip's one highlight: it slides to the current step's tile with a transform only, once per change
 *  (a jump from Main 1 to Attackers is one slide, not a hop per step). Nothing else in the track moves. */
function StepHighlight() {
  const ref = useRef<HTMLSpanElement>(null);
  const phase = useGameStore((s) => s.gameState?.phase);
  const turn = useGameStore((s) => s.gameState?.turn_number ?? 0);
  const pace = usePresentationPace();
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const seen = useRef<{ x: number; turn: number } | null>(null);

  useLayoutEffect(() => {
    const hl = ref.current;
    const track = hl?.parentElement;
    if (!hl || !track) return;
    const place = (animate: boolean) => {
      const tile = track.querySelector<HTMLElement>("[data-phase-now]");
      if (!tile) { hl.style.opacity = "0"; seen.current = null; return; }
      let x = 0;
      for (let el: HTMLElement | null = tile; el && el !== track; el = el.offsetParent as HTMLElement | null) x += el.offsetLeft;
      hl.style.opacity = "1";
      hl.style.width = `${tile.offsetWidth}px`;
      hl.style.height = `${tile.offsetHeight}px`;
      hl.style.top = `${tile.offsetTop}px`;
      const before = seen.current;
      hl.style.transform = `translateX(${x}px)`;
      if (animate && before && before.x !== x && before.turn === turn && pace > 0 && !reducedMotion && !document.hidden
        && typeof hl.animate === "function") {
        hl.getAnimations().forEach((running) => running.cancel());
        hl.animate([{ transform: `translateX(${before.x}px)` }, { transform: `translateX(${x}px)` }],
          { duration: 200 * pace, easing: "cubic-bezier(0.2, 0, 0, 1)" });
      }
      seen.current = { x, turn };
    };
    place(true);
    // A fit change or resize moves the tiles themselves: follow without animating.
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => place(false));
    observer?.observe(track);
    return () => observer?.disconnect();
  }, [phase, turn, pace, reducedMotion]);

  return <span ref={ref} aria-hidden className="strip-step-hl" />;
}

/** A main or combat phase's ordinal this turn, when an effect has added one
 *  (CR 500.8). Read from the engine's own tally of steps begun, so an added
 *  phase is numbered once it begins, never predicted. */
export function useStepLabel(phase: Phase): string {
  const { t } = useTranslation("game");
  const begun = useGameStore((s) => s.gameState?.steps_started_this_turn?.[phase] ?? 0);
  // The first main phase is the precombat one, so postcombat mains count from 2.
  if (phase === "PostCombatMain" && begun > 1) return t("phaseStep.mainNumbered", { number: begun + 1 });
  if (phase === "BeginCombat" && begun > 1) return t("phaseStep.combatNumbered", { number: begun });
  return t(`phaseShortName.${phase}`);
}

/** One step: a small tile with its icon, and its name while it is the current step. It is
 *  the same stop button for every step (`usePhaseStopCycle` is the only authority for what
 *  a click does); a stop shows as an outline in the scope's colour. */
function PhaseStep({ phase, showName = false }: { phase: Phase; showName?: boolean }) {
  const { t } = useTranslation("game");
  const tooltipId = useId();
  const currentPhase = useGameStore((s) => s.gameState?.phase);
  const begun = useGameStore((s) => s.gameState?.steps_started_this_turn?.[phase] ?? 0);
  const label = useStepLabel(phase);
  const { stop, cyclePhase } = usePhaseStopCycle(phase);
  const isActive = phase === currentPhase;
  const isDone = !isActive && begun > 0;
  const tooltip = getPhaseTooltip(t, phase, stop?.scope, isActive);
  // On the docked strip a tile never changes size: the current step is marked by the one sliding highlight
  // (`StepHighlight`) and named in the fixed label slot, so it carries `data-phase-now`, which no size rule reads.
  const now = !showName;

  return (
    <button
      type="button"
      data-phase={phase}
      data-glide={`step-${phase}`}
      {...(now ? { "data-phase-now": isActive ? "true" : undefined } : { "data-phase-current": isActive ? "true" : undefined })}
      data-phase-done={isDone ? "true" : undefined}
      data-phase-stop={stop?.scope}
      className="two-mains-step group"
      onClick={cyclePhase}
      onKeyDown={keepActivationKeysLocal}
      aria-label={tooltip}
      aria-describedby={tooltipId}
      aria-pressed={stop !== undefined}
    >
      <PhaseIconFor phase={phase} className="h-3.5 w-3.5 shrink-0" />
      <span aria-hidden className="two-mains-step-name" data-shown={isActive || showName ? "" : undefined}>{label}</span>
      <GameplayTooltip id={tooltipId}>{tooltip}</GameplayTooltip>
    </button>
  );
}

/** Scratch strip mock-ups, the densest fit step: a group of steps as one tile. A click opens
 *  its member tiles, where each step is the same stop button as everywhere else (so main's
 *  click cycle is unchanged, one click further). The current group names the current step. */
function PhaseGroupTile({ steps, name, gathered = false }: { steps: Phase[]; name: string; gathered?: boolean }) {
  const { t } = useTranslation("game");
  const currentPhase = useGameStore((s) => s.gameState?.phase);
  const phaseStops = usePreferencesStore((s) => s.phaseStops);
  const begun = useGameStore((s) => steps.some((p) => (s.gameState?.steps_started_this_turn?.[p] ?? 0) > 0));
  const current = steps.find((p) => p === currentPhase);
  const stops = phaseStops.filter((s) => steps.includes(s.phase));
  const scope = stops.length > 0 ? stops[0].scope : undefined;
  const label = useStepLabel(current ?? steps[0]);
  return (
    <PopoverMenu
      ariaLabel={name}
      variant="dialog"
      menuWidthPx={gathered ? 4 * 72 + 28 : steps.length * 72 + 28}
      ownsActivationKeys
      matchTriggerScale
      renderTrigger={({ ref, toggle }) => (
        <button
          ref={ref}
          type="button"
          data-phase-group={steps.join(",")}
          data-glide={`group-${steps[0]}`}
          data-phase-now={current ? "true" : undefined}
          data-phase-done={!current && begun ? "true" : undefined}
          data-phase-stop={scope}
          aria-label={gathered ? t("playerBar.moreAria") : `${name}${stops.length ? `: ${stops.length}` : ""}`}
          aria-haspopup="dialog"
          className="two-mains-step group"
          onClick={(event) => { event.stopPropagation(); toggle(event); }}
          onKeyDown={keepActivationKeysLocal}
        >
          <PhaseIconFor phase={current ?? steps[0]} className="h-3.5 w-3.5 shrink-0" />
          {current && <span aria-hidden className="two-mains-step-name">{label}</span>}
          {stops.length > 1 && <span aria-hidden className="two-mains-group-count">{stops.length}</span>}
        </button>
      )}
    >
      {() => (
        <div data-testid={gathered ? "bar-phase-stops" : "two-mains-group-members"} className="two-mains-group-members" data-gathered={gathered ? "" : undefined}>
          {steps.map((step) => <PhaseStep key={step} phase={step} showName />)}
        </div>
      )}
    </PopoverMenu>
  );
}

/** The turn's eleven steps as small tiles in three groups, the combat steps between the
 *  two mains: the current tile widens to name its step, a stopped tile is outlined in its
 *  scope's colour. Every step is its own button at every size the bar has room for. With
 *  `grouped` (the densest fit step) the steps fold into five group tiles; no step is hidden
 *  and none loses its stop control. */
export function TwoMainsTrack({ grouped = false, gathered = false }: { grouped?: boolean; gathered?: boolean } = {}) {
  if (gathered) {
    // Past the five groups: all eleven steps behind one tile, for a strip too narrow even for those.
    return (
      <div data-testid="bar-phase-tiles" data-grouped="" data-gathered="" className="two-mains-track">
        <PhaseGroupTile steps={[...BEGINNING, "PreCombatMain", ...COMBAT_STEPS, "PostCombatMain", ...ENDING]} name="Steps" gathered />
        <StepHighlight />
      </div>
    );
  }
  if (grouped) {
    return (
      <div data-testid="bar-phase-tiles" data-grouped="" className="two-mains-track">
        <PhaseGroupTile steps={BEGINNING} name="Beginning" />
        <PhaseStep phase="PreCombatMain" />
        <PhaseGroupTile steps={COMBAT_STEPS} name="Combat" />
        <PhaseStep phase="PostCombatMain" />
        <PhaseGroupTile steps={ENDING} name="Ending" />
        <StepHighlight />
      </div>
    );
  }
  return (
    <div data-testid="bar-phase-tiles" className="two-mains-track">
      <div className="two-mains-group">{BEGINNING.map((step) => <PhaseStep key={step} phase={step} />)}</div>
      <PhaseStep phase="PreCombatMain" />
      <div data-testid="two-mains-combat" className="two-mains-group">
        {COMBAT_STEPS.map((step) => <PhaseStep key={step} phase={step} />)}
      </div>
      <PhaseStep phase="PostCombatMain" />
      <div className="two-mains-group">{ENDING.map((step) => <PhaseStep key={step} phase={step} />)}</div>
      <StepHighlight />
    </div>
  );
}

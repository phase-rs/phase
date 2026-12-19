import { useId } from "react";
import { useTranslation } from "react-i18next";

import type { Phase } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../stores/gameStore.ts";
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

/** A main or combat phase's ordinal this turn, when an effect has added one
 *  (CR 500.8). Read from the engine's own tally of steps begun, so an added
 *  phase is numbered once it begins, never predicted. */
function useStepLabel(phase: Phase): string {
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
function PhaseStep({ phase }: { phase: Phase }) {
  const { t } = useTranslation("game");
  const tooltipId = useId();
  const currentPhase = useGameStore((s) => s.gameState?.phase);
  const begun = useGameStore((s) => s.gameState?.steps_started_this_turn?.[phase] ?? 0);
  const label = useStepLabel(phase);
  const { stop, cyclePhase } = usePhaseStopCycle(phase);
  const isActive = phase === currentPhase;
  const isDone = !isActive && begun > 0;
  const tooltip = getPhaseTooltip(t, phase, stop?.scope, isActive);

  return (
    <button
      type="button"
      data-phase={phase}
      data-glide={`step-${phase}`}
      data-phase-current={isActive ? "true" : undefined}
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
      {isActive && <span aria-hidden className="two-mains-step-name">{label}</span>}
      <GameplayTooltip id={tooltipId}>{tooltip}</GameplayTooltip>
    </button>
  );
}

/** The turn's eleven steps as small tiles in three groups, the combat steps between the
 *  two mains: the current tile widens to name its step, a stopped tile is outlined in its
 *  scope's colour. Every step is its own button at every size the bar has room for; when
 *  it has not, the bar folds to main's popover of tiles (`PlayerBar` collapsed). */
export function TwoMainsTrack() {
  return (
    <div data-testid="bar-phase-tiles" className="two-mains-track">
      <div className="two-mains-group">{BEGINNING.map((step) => <PhaseStep key={step} phase={step} />)}</div>
      <PhaseStep phase="PreCombatMain" />
      <div data-testid="two-mains-combat" className="two-mains-group">
        {COMBAT_STEPS.map((step) => <PhaseStep key={step} phase={step} />)}
      </div>
      <PhaseStep phase="PostCombatMain" />
      <div className="two-mains-group">{ENDING.map((step) => <PhaseStep key={step} phase={step} />)}</div>
    </div>
  );
}

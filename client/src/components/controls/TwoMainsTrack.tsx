import { useId } from "react";
import { useTranslation } from "react-i18next";

import type { Phase } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { PhaseIconFor } from "./phaseIcons.tsx";
import {
  getPhaseTooltip,
  SCOPE_DOT_CLASS,
  usePhaseStopCycle,
} from "./PhaseStopBar.tsx";

const BEGINNING: Phase[] = ["Upkeep", "Draw"];
export const COMBAT_STEPS: Phase[] = [
  "BeginCombat",
  "DeclareAttackers",
  "DeclareBlockers",
  "CombatDamage",
  "EndCombat",
];
const ENDING: Phase[] = ["End", "Cleanup"];

/** `main` and `name` are words; `icon` is a combat step where the words do not
 *  fit; `dot` is a step that is not current and not a main (every one of them
 *  is still its own button, so any stop can be set with one press). */
type StepLook = "main" | "name" | "icon" | "dot" | "tile";

/** Scratch: the stop-style option under review (set on <html data-stop-style>). */
const STOP_STYLE = typeof document === "undefined" ? undefined : document.documentElement.dataset.stopStyle;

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

/** One step: the same stop button in every look (`usePhaseStopCycle` is the
 *  only authority for what a click does). */
function PhaseStep({ phase, look: wanted }: { phase: Phase; look: StepLook }) {
  const look: StepLook = STOP_STYLE === "B" ? "tile" : wanted;
  const { t } = useTranslation("game");
  const tooltipId = useId();
  const currentPhase = useGameStore((s) => s.gameState?.phase);
  const begun = useGameStore((s) => s.gameState?.steps_started_this_turn?.[phase] ?? 0);
  const label = useStepLabel(phase);
  const { stop, cyclePhase } = usePhaseStopCycle(phase);
  const isActive = phase === currentPhase;
  const isDone = !isActive && begun > 0;
  const tooltip = getPhaseTooltip(t, phase, stop?.scope, isActive);

  const marks = {
    "data-phase": phase,
    "data-glide": `step-${phase}`,
    "data-label": look === "main" || look === "name" ? label : undefined,
    "data-phase-current": isActive ? ("true" as const) : undefined,
    "data-phase-done": isDone ? ("true" as const) : undefined,
    "data-phase-stop": stop?.scope,
    "data-step-look": look,
    className: "two-mains-step group",
  };
  const face = look === "tile" ? (
    <>
      <PhaseIconFor phase={phase} className="h-3.5 w-3.5 shrink-0" />
      {isActive && <span aria-hidden className="text-[12px] font-bold">{label}</span>}
    </>
  ) : look === "dot" ? (
    <span aria-hidden className={`two-mains-pip ${stop ? SCOPE_DOT_CLASS[stop.scope] : ""}`} />
  ) : (
    <>
      {look === "icon" && <PhaseIconFor phase={phase} className="h-4 w-4 shrink-0" />}
      {look !== "icon" && <span aria-hidden>{label}</span>}
      {stop && <span aria-hidden data-phase-stop-bar className={`two-mains-stop ${SCOPE_DOT_CLASS[stop.scope]}`} />}
    </>
  );
  return (
    <button
      {...marks}
      type="button"
      onClick={cyclePhase}
      onKeyDown={keepActivationKeysLocal}
      aria-label={tooltip}
      aria-describedby={tooltipId}
      aria-pressed={stop !== undefined}
    >
      {face}
      <GameplayTooltip id={tooltipId}>{tooltip}</GameplayTooltip>
    </button>
  );
}

/** Two mains: Main 1 and Main 2 always in words, the combat steps between them
 *  (words while combat runs, small dots otherwise), the beginning and ending
 *  steps as dots until one is current. Every step is its own button at every
 *  size the bar has room for; when it has not, the bar folds to main's tiles
 *  (`PlayerBar` collapsed), never to a button that opens another one. */
export function TwoMainsTrack({ compact }: {
  /** Combat steps other than the current one show as icons. */
  compact: boolean;
}) {
  const { t } = useTranslation("game");
  const phase = useGameStore((s) => s.gameState?.phase);
  const inCombat = phase !== undefined && COMBAT_STEPS.includes(phase);

  const dots = (steps: Phase[]) => steps.map((step) => (
    <PhaseStep key={step} phase={step} look={step === phase ? "name" : "dot"} />
  ));

  return (
    <>
      <div data-testid="bar-phase-tiles" className="two-mains-track">
        <div className="two-mains-group">{dots(BEGINNING)}</div>
        <PhaseStep phase="PreCombatMain" look="main" />
        <div data-testid="two-mains-combat" data-in-combat={inCombat ? "true" : undefined} className="two-mains-combat">
          {COMBAT_STEPS.map((step) => (
            <PhaseStep key={step} phase={step} look={!inCombat ? "dot" : compact && step !== phase ? "icon" : "name"} />
          ))}
        </div>
        <PhaseStep phase="PostCombatMain" look="main" />
        <div className="two-mains-group">{dots(ENDING)}</div>
      </div>
      {/* Never drawn: the width the open combat steps will need. Clipped to
          nothing, so that it never reads as the row overflowing. */}
      <span aria-hidden className="two-mains-sizer">
        <span data-combat-sizer="" data-in-combat="true" className="two-mains-combat">
          {COMBAT_STEPS.map((step) => <span key={step} data-label={t(`phaseShortName.${step}`)} className="two-mains-step" />)}
        </span>
      </span>
    </>
  );
}

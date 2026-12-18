import { useCallback, useLayoutEffect, useState, type Ref } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { usePlayerDesignations } from "../../hooks/usePlayerDesignations.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useLifeBarFits } from "../../hooks/useLifeBarFits.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { seatTurnTone } from "../../viewmodel/stateDisplay.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { getWaitingForPlayerChoiceIds } from "../../viewmodel/gameStateView.ts";
import { ScoreBadge } from "../draft/ScoreBadge.tsx";
import { SandboxLifeCorrection } from "../board/SandboxLifeCorrection.tsx";
import { UndoButton } from "../board/UndoButton.tsx";
import { LifeBarTrack } from "../controls/LifeBar.tsx";
import { useLifeBarModel } from "../../hooks/useLifeBar.ts";
import { LifeTotal } from "../controls/LifeTotal.tsx";
import { ManaPoolSummary } from "./ManaPoolSummary.tsx";
import { PhaseIndicatorLeft, PhaseIndicatorRight, CombatPhaseIndicator } from "../controls/PhaseStopBar.tsx";
import { CityBlessingBadge, ConditionBadge, CounterBadge, DungeonBadge, EnduringStoryBadge, InitiativeBadge, MonarchBadge, PendingSpellBadge, PoisonCounterBadge, RingBenefitsBadge, StatusBadge, UnboundedBadge } from "./HudBadges.tsx";
import { EnchantmentsBadge } from "./EnchantmentsBadge.tsx";
import { HudPlate } from "./HudPlate.tsx";
import { NextUpBadge } from "./NextUpBadge.tsx";
import { PlayerBar } from "./PlayerBar.tsx";
import { StormCounter } from "./StormCounter.tsx";
import { PlayerLatency } from "./PlayerLatency.tsx";
import { useTurnStepText } from "./turnStepText.ts";

interface PlayerHudProps {
  /** The HUD's root node. The action rail measures it, together with the
   *  `data-player-hud-side-controls` column, to keep its status row clear of
   *  the plate and Undo on short landscape screens. */
  ref?: Ref<HTMLDivElement>;
  /** The slim bar's host inside the action rail's status line. The side controls
   *  sit there between the turn status and the hand badge, so they never add a
   *  line to the rail and never move the local commander. Absent on the stacked
   *  plate, where they stay beside the plate. */
  sideControlsHost?: HTMLDivElement | null;
}

/** One DOM node for the side buttons, moved between the HUD and the rail. React
 *  renders into it throughout, so an open life editor and its draft survive the
 *  move, and so does focus. */
function useSideControlsNode() {
  const [node] = useState(() => {
    const element = document.createElement("div");
    element.style.display = "contents";
    return element;
  });
  return node;
}

function useMovableNode(node: HTMLDivElement, target: HTMLElement | null | undefined) {
  useLayoutEffect(() => {
    if (!target || node.parentElement === target) return;
    const focused = node.contains(document.activeElement) ? (document.activeElement as HTMLElement) : null;
    target.append(node);
    focused?.focus();
  }, [node, target]);
}

export function PlayerHud({ ref, sideControlsHost }: PlayerHudProps) {
  const { t } = useTranslation("game");
  const playerId = usePerspectivePlayerId();
  // CR 805.4a: the engine's turn owner, resolved by the one display model, so a
  // teammate's shared turn marks this plate and an ownerless turn marks none.
  const stateDisplay = useStateDisplay();
  const isMyTurn = seatTurnTone(stateDisplay, playerId) !== null;
  const speed = useGameStore((s) => s.gameState?.players[playerId]?.speed ?? 0);
  const poisonCounters = useGameStore((s) => s.gameState?.players[playerId]?.poison_counters ?? 0);
  const radCounters = useGameStore((s) => s.gameState?.players[playerId]?.player_counters?.Rad ?? 0);
  const experienceCounters = useGameStore((s) => s.gameState?.players[playerId]?.player_counters?.Experience ?? 0);
  const designations = usePlayerDesignations(playerId);
  const isPhasedOut = useGameStore(
    (s) => s.gameState?.players[playerId]?.status?.type === "PhasedOut",
  );
  const isUnderAttack = useGameStore(
    (s) => s.gameState?.combat?.attackers.some(
      (a) => a.attack_target.type === "Player" && a.attack_target.data === playerId,
    ) ?? false,
  );
  const matchScore = useGameStore((s) => s.gameState?.match_score ?? null);
  const showMatchScore = useGameStore((s) => s.gameState?.match_config?.match_type === "Bo3");
  const stormCount = useGameStore((s) => s.gameState?.derived?.storm_count ?? 0);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const dispatch = useGameStore((s) => s.dispatch);
  const isMobile = useIsMobile();
  const isCompactHeight = useIsCompactHeight();
  const lifeBarFits = useLifeBarFits();
  // Decided from the model, not the element: a seat with no bar (∞, Horde, no published
  // starting total) must not reserve the bar row or the plate's bar minimum width.
  const { model: lifeBarModelForSeat } = useLifeBarModel(playerId);
  const compact = isMobile || isCompactHeight;

  const canActForWaitingState = useCanActForWaitingState();
  // CR 115.1: the engine's legal set can name this seat. `getWaitingForPlayerChoiceIds`
  // is the single WaitingFor -> choosable-PlayerId authority every seat-rendering
  // surface reads, so a new player-targetable prompt lights this HUD up without a
  // per-variant branch here. The hook resolves the REAL seat (may this client
  // answer?); `playerId` is the RENDERED seat (did the engine name it?). CR 723:
  // under a turn-control effect these are different players, and both questions
  // still have to be answered.
  const isValidTarget =
    canActForWaitingState && getWaitingForPlayerChoiceIds(waitingFor).includes(playerId);

  const handleTargetClick = useCallback(() => {
    if (isValidTarget) {
      dispatch({ type: "ChooseTarget", data: { target: { Player: playerId } } });
    }
  }, [isValidTarget, dispatch, playerId]);

  const hudTone = isValidTarget ? "lime" : isMyTurn ? "emerald" : "neutral";
  // The plate becomes a button that targets this player while it is a valid
  // target, and a tap on a badge inside it is then a tap on that button.
  // Otherwise the badges only explain, so a tap shows their explanation.
  const badgeTouch = isValidTarget ? "ignore" : "toggle";
  const seatColor = useSeatColor(playerId);
  const avatarIdentity = useMultiplayerStore((s) => s.playerAvatars.get(playerId) ?? null);
  const stepText = useTurnStepText();
  // Below `lg`, and on a compact-height desktop, the stacked HUD is unchanged.
  // Only the normal-height desktop gets the docked slim bar.
  const slimBar = !compact;
  const [sideControlsAnchor, setSideControlsAnchor] = useState<HTMLDivElement | null>(null);
  const sideControlsNode = useSideControlsNode();
  // The side controls ride in the rail's status line on the slim bar, so they
  // are always on screen with it: a host means "rail", and without one (the
  // stacked plate) they stay beside the plate.
  const sidePlacement = slimBar && sideControlsHost ? "rail" : "side";
  const sideControlsDocked = sidePlacement === "rail";
  // The placement only changes with the screen (load, a resize across the slim bar's
  // limit), where the layout snaps: the controls move without motion.
  useMovableNode(sideControlsNode, sideControlsDocked ? sideControlsHost : sideControlsAnchor);
  const savedRailScale = usePreferencesStore((s) => s.flexLayout.scales?.actionRail ?? 1);
  // In the rail's status line the buttons grow with an enlarged rail, as the chips beside them do,
  // and only a rail shrunk below its base size is countered, so their touch area never shrinks.
  // The measured cap never goes below 1, so this never reads it: the cap is measured from this
  // very line, and a size that followed the cap would keep moving the cap.
  const railShrink = Math.min(savedRailScale, 1);
  const label = getPlayerDisplayName(playerId, playerId);
  const targetClick = isValidTarget ? handleTargetClick : undefined;
  // The turn-owner line is the only part of the bar that can be empty before a
  // game state exists; the bar itself never mounts then (PlayerArea gates it).
  const step = stepText ?? { step: "", phase: undefined, turn: "", tone: "text-slate-300" };

  const mana = (
    <div className={`flex min-w-0 items-center ${compact ? "gap-1" : "gap-2"}`}>
      <PlayerLatency playerId={playerId} />
      <ManaPoolSummary playerId={playerId} size={compact ? "sm" : "default"} />
    </div>
  );
  const badges = (
    <>
      <EnchantmentsBadge playerId={playerId} />
      <StormCounter count={stormCount} />
      {showMatchScore && matchScore ? <ScoreBadge score={matchScore} player={0} /> : null}
      {designations.isMonarch ? <MonarchBadge touch={badgeTouch} /> : null}
      {designations.hasInitiative ? <InitiativeBadge touch={badgeTouch} /> : null}
      {designations.hasCityBlessing ? <CityBlessingBadge touch={badgeTouch} /> : null}
      {designations.hasEnduringStory ? <EnduringStoryBadge touch={badgeTouch} /> : null}
      {designations.dungeonRoom ? (
        <DungeonBadge room={designations.dungeonRoom} />
      ) : null}
      {isPhasedOut ? <StatusBadge label={t("player.phasedOut")} tone="neutral" /> : null}
      {designations.ringLevel > 0 ? (
        <RingBenefitsBadge
          level={designations.ringLevel}
          ringBearerName={designations.ringBearerName}
        />
      ) : null}
      {designations.energy > 0 ? (
        <CounterBadge kind="energy" value={designations.energy} touch={badgeTouch} />
      ) : null}
      {poisonCounters > 0 ? (
        <PoisonCounterBadge playerId={playerId} value={poisonCounters} touch={badgeTouch} />
      ) : null}
      {radCounters > 0 ? <CounterBadge kind="rad" value={radCounters} touch={badgeTouch} /> : null}
      {experienceCounters > 0 ? (
        <CounterBadge kind="experience" value={experienceCounters} touch={badgeTouch} />
      ) : null}
      {speed > 0 ? <CounterBadge kind="speed" value={speed} touch={badgeTouch} /> : null}
      {designations.pendingSpellModifiers.length > 0
      || designations.pendingSpellReductions.length > 0 ? (
        <PendingSpellBadge
          modifiers={designations.pendingSpellModifiers}
          reductions={designations.pendingSpellReductions}
          touch={badgeTouch}
        />
      ) : null}
      {designations.statusConditions.map((condition, i) => (
        <ConditionBadge
          key={`${condition.kind.type}-${condition.source ?? "x"}-${i}`}
          condition={condition}
          touch={badgeTouch}
        />
      ))}
      {designations.unboundedFamilies.map(
        (u) => (
          <UnboundedBadge key={u.family} family={u.family} published touch={badgeTouch} />
        ),
      )}
    </>
  );
  const nextUp = <NextUpBadge playerId={playerId} compact={compact} />;
  // Undo's place is held in the rail's status line, so Undo arriving moves nothing.
  // The rail copy stays in normal DOM/tab order, before its status/hand chips.
  // Counter the rail's box scale so shrinking it cannot shrink the 44px touch
  // extensions. In the status line the extension stays inside the button, which is
  // already wider than 44px, so the slot measures the button and the row keeps its
  // gaps; beside the plate the padding contains the extension.
  const sideControls = (
    <div
      data-player-hud-side-controls=""
      data-placement={sideControlsDocked ? "rail" : "side"}
      style={sideControlsDocked ? { zoom: `calc(var(--screen-scale) / (var(--corner-zoom) * ${railShrink}))` } : undefined}
      className={`pointer-events-none z-20 flex w-max ${sideControlsDocked ? "flex-row-reverse items-center" : slimBar ? "flex-col-reverse" : "flex-col"} gap-1 [&>*]:pointer-events-auto touch-tablet:gap-[22px] touch-tablet:[&>button]:relative touch-tablet:[&>button]:after:absolute touch-tablet:[&>button]:after:left-0 ${sideControlsDocked ? "touch-tablet:[&>button]:after:right-0" : "touch-tablet:pr-2 touch-tablet:[&>button]:after:-right-2"} touch-tablet:[&>button]:after:top-[calc(50%_-_22px)] touch-tablet:[&>button]:after:bottom-[calc(50%_-_22px)] touch-tablet:[&>button]:after:content-[''] ${
        sideControlsDocked ? "relative"
          : `absolute left-full ml-1 items-start ${slimBar ? "bottom-0 touch-tablet:pb-[11px]" : "top-1/2 -translate-y-1/2"}`
      }`}
    >
      <SandboxLifeCorrection />
      <UndoButton holdPlace={sideControlsDocked} />
    </div>
  );

  return (
    <div
      ref={ref}
      style={{ zoom: "var(--screen-scale)" }}
      data-player-hud={playerId}
      data-phased-out={isPhasedOut ? "true" : undefined}
      className={slimBar
        ? `relative z-20 inline-flex min-w-0 max-w-full shrink-0 flex-row items-center ${isPhasedOut ? "opacity-40 grayscale" : ""}`
        : `relative z-20 flex shrink-0 flex-row flex-nowrap items-center justify-center ${compact ? "gap-1 px-0.5 py-0.5" : "gap-1.5 px-1 py-1 lg:gap-2 lg:px-2"} ${
            isPhasedOut ? "opacity-40 grayscale" : ""
          }`}
    >
      {slimBar ? (
        <>
          <PlayerBar
            playerId={playerId}
            label={label}
            tone={hudTone}
            active={isMyTurn}
            seatColor={seatColor}
            underAttack={isUnderAttack}
            avatarIdentity={avatarIdentity}
            step={step}
            onClick={targetClick}
            mana={mana}
            trailing={badges}
            nextUp={nextUp}
            turnActive={isMyTurn}
          />
          <div ref={setSideControlsAnchor} className="contents" />
          {createPortal(sideControls, sideControlsNode)}
        </>
      ) : (
        <>
          {/* The compact-height desktop keeps the old stacked row: the phase
              groups narrow to the current step on their own (lg: classes). */}
          {!isMobile && (
            <div
              data-testid="hud-phase-row"
              className={`absolute bottom-full left-1/2 z-30 mb-1 hidden -translate-x-1/2 flex-col items-center gap-1 lg:flex`}
            >
              <div data-testid="hud-phase-groups" className="flex items-center gap-1.5">
                <PhaseIndicatorLeft />
                <CombatPhaseIndicator />
                <PhaseIndicatorRight />
              </div>
            </div>
          )}
          <HudPlate
            label={label}
            tone={hudTone}
            active={isMyTurn}
            seatColor={seatColor}
            underAttack={isUnderAttack}
            avatarIdentity={avatarIdentity}
            playerId={playerId}
            turnActive={isMyTurn}
            turnSeatColor={seatColor}
            density={compact ? "compact" : "default"}
            onClick={targetClick}
            cornerBadge={nextUp}
            life={<LifeTotal playerId={playerId} size={compact ? "sm" : "lg"} hideLabel pop />}
            lifeBar={lifeBarFits && lifeBarModelForSeat ? <LifeBarTrack model={lifeBarModelForSeat} /> : undefined}
            trailing={badges}
          >
            {mana}
          </HudPlate>
          {sideControls}
        </>
      )}
    </div>
  );
}

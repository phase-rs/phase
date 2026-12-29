import { turnPlateStyle } from "./turnPlate.ts";
import { type CSSProperties, type ReactElement, type RefObject, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { PlayerLatency } from "./PlayerLatency.tsx";

import type { PlayerId } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { lifeBarModel } from "../../viewmodel/lifeBar.ts";
import { seatTurnTone } from "../../viewmodel/stateDisplay.ts";
import { useHasActionableAura } from "../../hooks/useHasActionableAura.ts";
import { useTurnStatus } from "../../hooks/useTurnStatus.ts";
import { usePlayerDesignations } from "../../hooks/usePlayerDesignations.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useLifeBarFits } from "../../hooks/useLifeBarFits.ts";
import { formatLifeReadout, lifeReadoutTitle, lifeTierClass, useDisplayedLife } from "../../hooks/useDisplayedLife.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { RefreshWidgetLimitsContext } from "../../hooks/useDraggableWidget.ts";
import { tabbableElements } from "../ui/focusTarget.ts";
import { useHordeDeckMeta } from "../../hooks/useHordeDeckMeta.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import type { PlayerAvatarIdentity } from "../../services/playerAvatars.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getOpponentDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { partitionByType } from "../../viewmodel/battlefieldProps.ts";
import {
  getAllOpponentIds,
  getOpponentIds,
  getWaitingForClickTargetRefs,
  getWaitingForPlayerChoiceIds,
  isOneOnOne,
  isTeammateSeat,
  resolveFocusedOpponent,
} from "../../viewmodel/gameStateView.ts";
import { HordeClockReadout } from "../controls/HordeClockReadout.tsx";
import { LifeBarTrack } from "../controls/LifeBar.tsx";
import { useLifeBarModel } from "../../hooks/useLifeBar.ts";
import { LifeTotal } from "../controls/LifeTotal.tsx";
import { ManaPoolSummary } from "./ManaPoolSummary.tsx";
import { ScoreBadge } from "../draft/ScoreBadge.tsx";
import { CityBlessingBadge, CounterBadge, DungeonBadge, EnduringStoryBadge, HordeRulesBadge, InitiativeBadge, MonarchBadge, PoisonCounterBadge, StatusBadge, UnboundedBadge } from "./HudBadges.tsx";
import { AurasHoverPreview } from "./AurasHoverPreview.tsx";
import { AvatarHoverPreview } from "./AvatarHoverPreview.tsx";
import { BattlefieldPeekPopover } from "./BattlefieldPeekPopover.tsx";
import { EnchantmentsBadge } from "./EnchantmentsBadge.tsx";
import { HudPlate } from "./HudPlate.tsx";
import { IncomingAttackersPopover } from "./IncomingAttackersPopover.tsx";
import { KickConfirmDialog } from "./KickConfirmDialog.tsx";
import { MoreBadges } from "./MoreBadges.tsx";
import { NextUpBadge } from "./NextUpBadge.tsx";
import { UnderAttackOverlay } from "./UnderAttackOverlay.tsx";

import type { ObjectId } from "../../adapter/types.ts";

const EMPTY_OBJECT_IDS: readonly ObjectId[] = [];

/** A tab at least this much in view counts as fully in sight; a clipped one is far below it. */
const FULLY_VISIBLE_RATIO = 0.99;
// Same condition as the CSS touch-phone variant, in either orientation.
const TOUCH_PHONE_QUERY = "(pointer: coarse) and (max-width: 699px), (pointer: coarse) and (max-height: 699px)";

// In focused multiplayer the two seats split the free space equally. A
// basis of twice the tabs' extra height buys the opponent exactly that height
// after the split, so a larger nameplate does not shrink its creature lane.
function reserveTabHeight(tabs: HTMLDivElement | null) {
  const seat = tabs?.closest<HTMLElement>("[data-focused-opponent]");
  if (!tabs || !seat) return;
  const measure = () => seat.style.setProperty("--opponent-tabs-height", `${tabs.offsetHeight}px`);
  measure();
  const observer = new ResizeObserver(measure);
  observer.observe(tabs);
  return () => {
    observer.disconnect();
    seat.style.removeProperty("--opponent-tabs-height");
  };
}

// The step chip yields to the player's name: it shows only while the name still
// reads in full beside it. The step is also named on the shown board's strip.
function yieldStepChipToName(chip: HTMLSpanElement | null) {
  const tab = chip?.closest("button");
  const name = tab?.querySelector<HTMLElement>("[data-opponent-tab-name]");
  if (!chip || !tab || !name) return;
  const measure = () => {
    chip.style.display = "";
    if (name.scrollWidth > name.clientWidth) chip.style.display = "none";
  };
  measure();
  const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
  resizeObserver?.observe(tab);
  resizeObserver?.observe(name);
  // Badges mounting or the name changing can crowd the row without resizing it.
  // Style writes are not watched, so `measure` cannot retrigger itself.
  const contentObserver = new MutationObserver(measure);
  contentObserver.observe(tab, { childList: true, characterData: true, subtree: true });
  return () => {
    resizeObserver?.disconnect();
    contentObserver.disconnect();
  };
}

interface OpponentHudProps {
  opponentName?: string | null;
  splitOverview?: boolean;
  /**
   * P2P host-only callback to kick a player. When provided AND the game is
   * 3+ players, an inline kick button appears on each opponent tab. The
   * adapter handles auto-concede + denylist + wire broadcast.
   */
  onKickPlayer?: (playerId: PlayerId) => void;
}

export function OpponentHud({
  opponentName,
  splitOverview = false,
  onKickPlayer,
}: OpponentHudProps) {
  const { t } = useTranslation("game");
  const [kickTarget, setKickTarget] = useState<PlayerId | null>(null);
  const playerId = usePerspectivePlayerId();
  const focusedOpponent = useUiStore((s) => s.focusedOpponent) as PlayerId | null;
  const setFocusedOpponent = useUiStore((s) => s.setFocusedOpponent);
  const followActiveOpponent = usePreferencesStore((s) => s.followActiveOpponent);
  const setFollowActiveOpponent = usePreferencesStore((s) => s.setFollowActiveOpponent);
  const opponentHudDensity = usePreferencesStore((s) => s.opponentHudDensity);
  const setOpponentHudDensity = usePreferencesStore((s) => s.setOpponentHudDensity);
  const gameState = useGameStore((s) => s.gameState);
  const isMobileViewport = useIsMobile();
  const phoneBadges = useMediaQuery(TOUCH_PHONE_QUERY) && !splitOverview;
  const isCompactHeight = useIsCompactHeight();
  const lifeBarFits = useLifeBarFits();
  const stateDisplay = useStateDisplay();
  const forceCompactHud = isMobileViewport || isCompactHeight;

  // The Horde deck's engine-authored rules summary (undefined outside Horde).
  const hordeMeta = useHordeDeckMeta();

  const allOpponents = useMemo(
    () => getAllOpponentIds(gameState, playerId),
    [gameState, playerId],
  );

  const eliminated = gameState?.eliminated_players ?? [];
  const liveOpponents = useMemo(() => getOpponentIds(gameState, playerId), [gameState, playerId]);
  // Routed through `isOneOnOne` so this can't drift from GameBoard's
  // layout decision — the bug that motivated the helper was exactly
  // those two derivations disagreeing after an elimination. The
  // `gameState != null` guard preserves the original null-state default
  // (treat as 1v1) so the pre-game placeholder renders the pill, not an
  // empty rail. When only one opponent remains in a multi-seat game
  // (Commander pod → last rival), collapse back to the single pill so
  // eliminated tabs don't keep stealing focus/layout (#1324).
  const isMultiplayer =
    gameState != null && !isOneOnOne(gameState) && liveOpponents.length > 1;

  // The `OpponentTab` row renders with a default-focused opponent even when
  // `focusedOpponent` is null (it falls back to the first live opponent).
  // The cross-board glimpse must exclude the *visually* focused opponent,
  // not just the explicit one — otherwise the default-focused tab lights
  // up a redundant badge at game start.
  const effectiveFocused = resolveFocusedOpponent(focusedOpponent, liveOpponents);
  const activeOpponentId = gameState?.active_player;
  const activeFollowedOpponent =
    activeOpponentId != null && liveOpponents.includes(activeOpponentId)
      ? activeOpponentId
      : null;

  // Cross-board attacker glimpse: for each non-focused opponent, collect the
  // ids of their creatures currently attacking the local player or their
  // permanents. Used by `OpponentTab` to render a badge + hover popover so
  // the defender can assess incoming threats without switching focus.
  const attackers = gameState?.combat?.attackers;
  const objectsMap = gameState?.objects;
  const incomingByOpponent = useMemo(() => {
    const map = new Map<PlayerId, ObjectId[]>();
    if (!attackers || !objectsMap) return map;
    for (const attacker of attackers) {
      const attackerObj = objectsMap[attacker.object_id];
      if (!attackerObj) continue;
      const controller = attackerObj.controller;
      // Skip my own attackers; they can't be attacking me.
      if (controller === playerId) continue;
      // Skip the focused opponent — their board is on screen, arrows already
      // draw. The badge would be redundant.
      if (effectiveFocused != null && controller === effectiveFocused) continue;

      const target = attacker.attack_target;
      const targetsMe =
        (target.type === "Player" && target.data === playerId)
        || ((target.type === "Planeswalker" || target.type === "Battle")
          && objectsMap[target.data]?.controller === playerId);
      if (!targetsMe) continue;

      const list = map.get(controller) ?? [];
      list.push(attacker.object_id);
      map.set(controller, list);
    }
    return map;
  }, [attackers, objectsMap, playerId, effectiveFocused]);

  useEffect(() => {
    if (
      focusedOpponent != null
      && liveOpponents.length > 0
      && !liveOpponents.includes(focusedOpponent)
    ) {
      setFocusedOpponent(liveOpponents[0] ?? null);
    }
  }, [focusedOpponent, liveOpponents, setFocusedOpponent]);

  useEffect(() => {
    const activeOpponentId = gameState?.active_player;
    if (!followActiveOpponent || !isMultiplayer || activeOpponentId == null) {
      return;
    }
    if (!liveOpponents.includes(activeOpponentId) || focusedOpponent === activeOpponentId) {
      return;
    }
    setFocusedOpponent(activeOpponentId);
  }, [
    followActiveOpponent,
    focusedOpponent,
    gameState?.active_player,
    isMultiplayer,
    liveOpponents,
    setFocusedOpponent,
  ]);

  const waitingFor = useGameStore((s) => s.waitingFor);
  const dispatch = useGameDispatch();
  const canActForWaitingState = useCanActForWaitingState();
  // `null` = the engine is not asking THIS client to click a target; `[]` = it is
  // asking but nothing is legal yet. `isTargeting` needs that distinction, which
  // is why the refs authority is read here rather than a length check. Two tab
  // behaviours ride on it: the peek popover's targeting presentation (legal
  // targets sorted to the front, cyan ring) and `showIncomingOnHover`, which
  // decides whether hovering an attacking tab shows threats or the board peek.
  const clickTargetRefs = useMemo(
    () => (canActForWaitingState ? getWaitingForClickTargetRefs(waitingFor) : null),
    [canActForWaitingState, waitingFor],
  );
  const isTargeting = clickTargetRefs !== null;
  const validPlayerTargetIds = useMemo(
    () => (canActForWaitingState ? getWaitingForPlayerChoiceIds(waitingFor) : []),
    [canActForWaitingState, waitingFor],
  );
  // Object targets grouped by their controller, so each `OpponentTab` can
  // show only that opponent's legal targets in the peek popover. The set
  // is empty when no object-targeting is in progress.
  const objectsMapForTargets = gameState?.objects;
  const legalObjectTargetsByController = useMemo(() => {
    const map = new Map<PlayerId, ObjectId[]>();
    if (!objectsMapForTargets) return map;
    for (const tgt of clickTargetRefs ?? []) {
      if (!("Object" in tgt)) continue;
      const obj = objectsMapForTargets[tgt.Object];
      if (!obj) continue;
      const list = map.get(obj.controller) ?? [];
      list.push(tgt.Object);
      map.set(obj.controller, list);
    }
    return map;
  }, [clickTargetRefs, objectsMapForTargets]);

  const handlePlayerTarget = useCallback(
    (targetPlayerId: number) => {
      dispatch({ type: "ChooseTarget", data: { target: { Player: targetPlayerId } } });
    },
    [dispatch],
  );
  const handleSelectFocus = useCallback(
    (opId: PlayerId) => {
      if (
        followActiveOpponent
        && activeFollowedOpponent != null
        && opId !== activeFollowedOpponent
      ) {
        setFollowActiveOpponent(false);
      }
      setFocusedOpponent(opId);
    },
    [
      activeFollowedOpponent,
      followActiveOpponent,
      setFocusedOpponent,
      setFollowActiveOpponent,
    ],
  );
  const handleToggleFollowActiveOpponent = useCallback(() => {
    setFollowActiveOpponent(!followActiveOpponent);
  }, [followActiveOpponent, setFollowActiveOpponent]);

  const disconnectedPlayers = useMultiplayerStore((s) => s.disconnectedPlayers);
  const connectionStatus = useMultiplayerStore((s) => s.connectionStatus);
  const isOnline = connectionStatus !== "disconnected";
  const primaryOpponentId =
    liveOpponents[0] ?? allOpponents[0] ?? (playerId === 0 ? 1 : 0);
  const primaryOpponentAvatarIdentity = useMultiplayerStore(
    (s) => s.playerAvatars.get(primaryOpponentId) ?? null,
  );
  // Always-called hook (rules-of-hooks) — used only on the 1v1 branch below.
  const primaryOpponentDesignations = usePlayerDesignations(primaryOpponentId);
  // Decided from the model, not the element (see PlayerHud).
  const { model: plateBarModel } = useLifeBarModel(primaryOpponentId);

  if (!isMultiplayer) {
    // 1v1: single opponent pill (existing design)
    const opponentId = primaryOpponentId;
    // CR 805.4a: the engine's turn owner, resolved by `useStateDisplay` (a
    // teammate's shared turn is emerald, an opponent's rose, no owner nothing).
    const opponentTurnTone = seatTurnTone(stateDisplay, opponentId);
    const isOpponentTurn = opponentTurnTone !== null;
    const isValidTarget = validPlayerTargetIds.includes(opponentId);
    const opponentCompanion = gameState?.players[opponentId]?.companion;
    const opponentSpeed = gameState?.players[opponentId]?.speed ?? 0;
    const opponentPoisonCounters = gameState?.players[opponentId]?.poison_counters ?? 0;
    const opponentRadCounters = gameState?.players[opponentId]?.player_counters?.Rad ?? 0;
    const opponentExperienceCounters = gameState?.players[opponentId]?.player_counters?.Experience ?? 0;
    const opponentDesignations = primaryOpponentDesignations;
    const isDisconnected = isOnline && disconnectedPlayers.has(opponentId);
    const isOpponentPhasedOut =
      gameState?.players[opponentId]?.status?.type === "PhasedOut";
    // The Horde seat has no life total (it decks out instead) — the engine flag
    // that marks it, also used by LifeTotal to show the library-as-clock.
    const isOpponentHorde = gameState?.players[opponentId]?.has_no_life_total ?? false;
    const showMatchScore = gameState?.match_config?.match_type === "Bo3";
    const matchScore = showMatchScore ? gameState?.match_score ?? null : null;
    const label = opponentName ?? getOpponentDisplayName(opponentId);
    const opponentAvatarIdentity = primaryOpponentAvatarIdentity;
    const compact = forceCompactHud;

    const hudTone = isValidTarget ? "lime" : opponentTurnTone ?? "neutral";
    // As in PlayerHud: the plate is a target button only while this opponent
    // is a valid target; otherwise a tap on a badge shows its explanation.
    const badgeTouch = isValidTarget ? "ignore" : "toggle";
    const opponentSeatColor = getSeatColor(opponentId, gameState?.seat_order);
    const isOpponentUnderAttack = gameState?.combat?.attackers.some(
      (a) => a.attack_target.type === "Player" && a.attack_target.data === opponentId,
    ) ?? false;

    return (
      <div
        data-player-hud={String(opponentId)}
        tabIndex={phoneBadges && allOpponents.length > 1 ? -1 : undefined}
        style={{ zoom: "var(--screen-scale)" }}
        data-phased-out={isOpponentPhasedOut ? "true" : undefined}
        className={`relative flex items-center ${compact ? "gap-1 py-0.5" : "gap-1.5 py-1"} ${
          isOpponentPhasedOut ? "opacity-40 grayscale" : ""
        }`}
      >
        <HudPlate
          label={label}
          tone={hudTone}
          active={isOpponentTurn}
          turnActive={isOpponentTurn}
          turnSeatColor={opponentSeatColor}
          seatColor={opponentSeatColor}
          underAttack={isOpponentUnderAttack}
          avatarIdentity={opponentAvatarIdentity}
          playerId={opponentId}
          density={compact ? "compact" : "default"}
          onClick={isValidTarget ? () => handlePlayerTarget(opponentId) : undefined}
          cornerBadge={<NextUpBadge playerId={opponentId} compact={compact} />}
          life={<LifeTotal playerId={opponentId} size={compact ? "sm" : "lg"} hideLabel pop />}
          lifeBar={lifeBarFits && plateBarModel ? <LifeBarTrack model={plateBarModel} /> : undefined}
          trailing={
            <>
              {isOpponentHorde && hordeMeta ? (
                <HordeRulesBadge deckLabel={hordeMeta.label} rules={hordeMeta.rules} />
              ) : null}
              <EnchantmentsBadge playerId={opponentId} />
              {matchScore ? <ScoreBadge score={matchScore} player={1} /> : null}
              {opponentDesignations.isMonarch ? <MonarchBadge touch={badgeTouch} /> : null}
              {opponentDesignations.hasInitiative ? <InitiativeBadge touch={badgeTouch} /> : null}
              {opponentDesignations.hasCityBlessing ? <CityBlessingBadge touch={badgeTouch} /> : null}
              {opponentDesignations.hasEnduringStory ? <EnduringStoryBadge touch={badgeTouch} /> : null}
              {opponentDesignations.dungeonRoom ? (
                <DungeonBadge room={opponentDesignations.dungeonRoom} />
              ) : null}
              {isOpponentPhasedOut ? <StatusBadge label={t("player.phasedOut")} tone="neutral" /> : null}
              {opponentDesignations.ringLevel > 0 ? (
                <CounterBadge
                  kind="ring"
                  value={opponentDesignations.ringLevel}
                  ringBearerName={opponentDesignations.ringBearerName}
                  touch={badgeTouch}
                />
              ) : null}
              {opponentDesignations.energy > 0 ? (
                <CounterBadge kind="energy" value={opponentDesignations.energy} touch={badgeTouch} />
              ) : null}
              {opponentPoisonCounters > 0 ? (
                <PoisonCounterBadge playerId={opponentId} value={opponentPoisonCounters} touch={badgeTouch} />
              ) : null}
              {opponentRadCounters > 0 ? (
                <CounterBadge kind="rad" value={opponentRadCounters} touch={badgeTouch} />
              ) : null}
              {opponentExperienceCounters > 0 ? (
                <CounterBadge kind="experience" value={opponentExperienceCounters} touch={badgeTouch} />
              ) : null}
              {opponentSpeed > 0 ? <CounterBadge kind="speed" value={opponentSpeed} touch={badgeTouch} /> : null}
              {opponentDesignations.unboundedFamilies.map((u) => (
                <UnboundedBadge key={u.family} family={u.family} published touch={badgeTouch} />
              ))}
              {opponentCompanion ? <StatusBadge label={t("badges.companion")} /> : null}
              {isOnline ? <ConnectionDotInline disconnected={isDisconnected} /> : null}
              <PlayerLatency playerId={opponentId} />
            </>
          }
        >
          <div className={`flex min-w-0 items-center ${compact ? "gap-1" : "gap-2"}`}>
            <ManaPoolSummary playerId={opponentId} size={compact ? "sm" : "default"} />
          </div>
        </HudPlate>
      </div>
    );
  }

  // Multiplayer: tabbed opponent selector
  const focusedId = effectiveFocused;
  const targetLabel = kickTarget != null ? getOpponentDisplayName(kickTarget) : "";
  const effectiveCompact = splitOverview || forceCompactHud || opponentHudDensity === "compact";

  return (
    // Single-row opponent rail. Tabs flex to share the available width — they
    // never wrap or scroll off-screen. Each tab is its own query container
    // (`@container`), so its contents progressively disclose: board-composition
    // stats appear only once a tab earns the width, then collapse back to
    // avatar + name + life when the row is squeezed by additional opponents on
    // a narrow (mobile) viewport. `max-w` on each tab caps its size so one or
    // two opponents don't balloon on desktop. KickConfirmDialog is a fixed
    // overlay portaled to document.body: this rail can sit inside a Flex Layout
    // DraggableWidget whose transform would otherwise become the containing
    // block for the dialog's `fixed` positioning and clip it to the rail box.
    // `data-opponent-strip`: the page reads the strip's minimum width from it (`useStripRoom`).
    <div ref={reserveTabHeight} data-opponent-strip="" className={`game-scaled-chrome flex w-full items-center justify-center ${splitOverview ? "gap-1 px-1 py-0.5" : "gap-1.5 px-2 py-1"}`}>
      {allOpponents.map((opId) => (
        <OpponentTab
          key={opId}
          playerId={opId}
          isFocused={focusedId === opId}
          isEliminated={eliminated.includes(opId)}
          isTeammate={isTeammateSeat(gameState, playerId, opId)}
          isValidTarget={validPlayerTargetIds.includes(opId)}
          isTargeting={isTargeting}
          legalObjectTargetIds={legalObjectTargetsByController.get(opId) ?? EMPTY_OBJECT_IDS}
          showMana={focusedId === opId}
          compact={effectiveCompact}
          splitOverview={splitOverview}
          phoneBadges={phoneBadges}
          incomingAttackerIds={incomingByOpponent.get(opId) ?? EMPTY_OBJECT_IDS}
          onSelectFocus={() => handleSelectFocus(opId)}
          onTargetPlayer={() => handlePlayerTarget(opId)}
          onKick={
            onKickPlayer && !eliminated.includes(opId)
              ? () => setKickTarget(opId)
              : undefined
          }
        />
      ))}
      {!forceCompactHud && !splitOverview && (
        <DensityToggle
          compact={opponentHudDensity === "compact"}
          onToggle={() =>
            setOpponentHudDensity(opponentHudDensity === "compact" ? "comfortable" : "compact")
          }
        />
      )}
      <FollowActiveToggle
        enabled={followActiveOpponent}
        onToggle={handleToggleFollowActiveOpponent}
        compact={splitOverview}
      />
      {createPortal(
        <KickConfirmDialog
          isOpen={kickTarget !== null}
          playerLabel={targetLabel}
          onConfirm={() => {
            if (kickTarget !== null && onKickPlayer) onKickPlayer(kickTarget);
            setKickTarget(null);
          }}
          onCancel={() => setKickTarget(null)}
        />,
        document.body,
      )}
    </div>
  );
}

function FollowActiveToggle({
  enabled,
  onToggle,
  compact = false,
}: {
  enabled: boolean;
  onToggle: () => void;
  compact?: boolean;
}) {
  const { t } = useTranslation("game");
  const tooltipId = useId();
  const tooltip = enabled
    ? t("opponentHud.followingActiveOpponent")
    : t("opponentHud.followActiveOpponent");

  return (
    <button
      type="button"
      aria-label={tooltip}
      aria-describedby={tooltipId}
      aria-pressed={enabled}
      onClick={onToggle}
      className={`phone-hit group relative flex shrink-0 items-center justify-center rounded-[8px] border transition-colors duration-150 ${compact ? "h-7 w-7" : "h-9 w-9"} ${
        enabled
          ? "border-amber-300/45 bg-amber-950/72 text-amber-100"
          : "border-white/10 bg-slate-950/82 text-slate-300 hover:border-white/20 hover:bg-slate-900 hover:text-white"
      }`}
    >
      <span
        aria-hidden
        className={`relative flex items-center justify-center rounded-full border ${compact ? "h-3.5 w-3.5" : "h-[18px] w-[18px]"} ${
          enabled ? "border-amber-200" : "border-current"
        }`}
      >
        <span className="absolute left-1/2 top-0 h-full w-px -translate-x-1/2 bg-current opacity-75" />
        <span className="absolute left-0 top-1/2 h-px w-full -translate-y-1/2 bg-current opacity-75" />
        <span
          className={`h-1.5 w-1.5 rounded-full ${
            enabled ? "bg-amber-200" : "bg-current"
          }`}
        />
      </span>
      <span
        id={tooltipId}
        role="tooltip"
        className="pointer-events-none absolute right-0 bottom-full z-[130] mb-2 hidden w-64 rounded-[8px] border border-white/10 bg-slate-950 px-3 py-2 text-left text-[11px] leading-snug font-medium text-slate-100 shadow-xl shadow-black/40 group-hover:block group-focus-visible:block"
      >
        {tooltip}
      </span>
    </button>
  );
}

/** Toggles the opponent rail between the comfortable two-row tabs and the
 *  compact single-row tabs, so players can reclaim vertical real-estate. */
function DensityToggle({
  compact,
  onToggle,
}: {
  compact: boolean;
  onToggle: () => void;
}) {
  const { t } = useTranslation("game");
  const tooltipId = useId();
  const tooltip = compact
    ? t("opponentHud.expandHud")
    : t("opponentHud.compactHud");

  return (
    <button
      type="button"
      aria-label={tooltip}
      aria-describedby={tooltipId}
      aria-pressed={compact}
      onClick={onToggle}
      className={`phone-hit group relative flex h-9 w-9 shrink-0 items-center justify-center rounded-[8px] border transition-colors duration-150 ${
        compact
          ? "border-cyan-300/45 bg-cyan-950/72 text-cyan-100"
          : "border-white/10 bg-slate-950/82 text-slate-300 hover:border-white/20 hover:bg-slate-900 hover:text-white"
      }`}
    >
      {/* Arrows-pointing-in (minimize) while comfortable; arrows-pointing-out
          (expand) while compact — the icon previews the action. */}
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden className="h-[18px] w-[18px]">
        {compact ? (
          <path strokeLinecap="round" strokeLinejoin="round" d="M3.75 3.75v4.5m0-4.5h4.5m-4.5 0L9 9M3.75 20.25v-4.5m0 4.5h4.5m-4.5 0L9 15M20.25 3.75h-4.5m4.5 0v4.5m0-4.5L15 9m5.25 11.25h-4.5m4.5 0v-4.5m0 4.5L15 15" />
        ) : (
          <path strokeLinecap="round" strokeLinejoin="round" d="M9 9V4.5M9 9H4.5M9 9 3.75 3.75M9 15v4.5M9 15H4.5M9 15l-5.25 5.25M15 9h4.5M15 9V4.5M15 9l5.25-5.25M15 15h4.5M15 15v4.5m0-4.5 5.25 5.25" />
        )}
      </svg>
      <span
        id={tooltipId}
        role="tooltip"
        className="pointer-events-none absolute right-0 bottom-full z-[130] mb-2 hidden w-64 rounded-[8px] border border-white/10 bg-slate-950 px-3 py-2 text-left text-[11px] leading-snug font-medium text-slate-100 shadow-xl shadow-black/40 group-hover:block group-focus-visible:block"
      >
        {tooltip}
      </span>
    </button>
  );
}

interface OpponentTabProps {
  playerId: PlayerId;
  isFocused: boolean;
  isEliminated: boolean;
  isTeammate: boolean;
  /** This opponent (the player) is a legal target right now. Drives the
   *  avatar's pulsing-crosshair target overlay and the tab's informational
   *  cyan accent. Distinct from `isTargeting` — the local player can be in
   *  a target-selection state where no player is legal but some of this
   *  opponent's permanents are. */
  isValidTarget: boolean;
  /** The local player is currently in a target-selection state (either
   *  human, trigger, or copy-retarget). When true, hovering this tab opens
   *  the battlefield peek popover so the targeter can read this opponent's
   *  board without committing to a focus switch. */
  isTargeting: boolean;
  /** Object ids legal to target right now that are controlled by this
   *  opponent. Empty when no object-targeting is active or when none of
   *  this opponent's permanents are legal. */
  legalObjectTargetIds: readonly ObjectId[];
  showMana: boolean;
  compact: boolean;
  splitOverview: boolean;
  phoneBadges: boolean;
  /** Attacker object ids this opponent has declared against me / my stuff.
   *  When non-empty, the tab renders a red ⚔×N badge and a hover popover
   *  with mini card images so the defender can assess incoming threats
   *  without first focusing this opponent's board. */
  incomingAttackerIds: readonly ObjectId[];
  /** Tab body click — always navigates focus, never targets. */
  onSelectFocus: () => void;
  /** Avatar click — fires `ChooseTarget` for this opponent. Only invoked
   *  when `isValidTarget`; the avatar is non-interactive otherwise. */
  onTargetPlayer: () => void;
  /** Host-only: when provided, render a small kick affordance on the tab. */
  onKick?: () => void;
}

function OpponentTab({
  playerId,
  isFocused,
  isEliminated,
  isTeammate: ally,
  isValidTarget,
  isTargeting,
  legalObjectTargetIds,
  showMana,
  compact,
  splitOverview,
  phoneBadges: phoneLayout,
  incomingAttackerIds,
  onSelectFocus,
  onTargetPlayer,
  onKick,
}: OpponentTabProps) {
  const { t } = useTranslation("game");
  const isMobile = useIsMobile();
  const gameState = useGameStore((s) => s.gameState);
  const hordeMeta = useHordeDeckMeta();
  // CR 805.4a: every seat of a shared turn is marked. The tone says whose side:
  // emerald for a teammate, rose for an opponent.
  const stateDisplay = useStateDisplay();
  const turnTone = seatTurnTone(stateDisplay, playerId);
  const isTheirTurn = turnTone === "rose";
  const turnActive = turnTone !== null;
  const phase = gameState?.phase;
  const { waitingSeatId, reason } = useTurnStatus();
  const isWaitingOnThem = waitingSeatId === playerId;
  const seatColor = getSeatColor(playerId, gameState?.seat_order);
  const isUnderAttack = gameState?.combat?.attackers.some(
    (a) => a.attack_target.type === "Player" && a.attack_target.data === playerId,
  ) ?? false;
  const [hoverPopover, setHoverPopover] = useState<"none" | "incoming" | "peek">("none");
  const hasIncoming = incomingAttackerIds.length > 0;
  const battlefieldPeekOnHover = usePreferencesStore((s) => s.battlefieldPeekOnHover);
  // Peek opens for any non-focused opponent on hover — a permanent scout
  // affordance — gated by user preference. Incoming-attackers popover
  // takes precedence during combat (when not in a target-selection state)
  // because the block-planning keyword detail it surfaces is the more
  // tactically relevant view. Incoming runs independently of the peek
  // preference: it's a different kind of affordance (threat surfacing,
  // not exploration) and disabling peek shouldn't hide imminent attacks.
  const peekEligible = !isFocused && battlefieldPeekOnHover;
  const showIncomingOnHover = hasIncoming && !isFocused && !isTargeting;
  const showPeekOnHover = peekEligible && !showIncomingOnHover;
  const hoverEnabled = showPeekOnHover || showIncomingOnHover;
  const tabRef = useRef<HTMLButtonElement>(null);
  const [fullyVisible, setFullyVisible] = useState(false);
  useEffect(() => {
    const tab = tabRef.current;
    if (!phoneLayout || !tab || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver((entries) => {
      // Not 1: a tab fully in sight can report 0.999 at fractional positions.
      setFullyVisible(entries[entries.length - 1].intersectionRatio >= FULLY_VISIBLE_RATIO);
    }, { threshold: FULLY_VISIBLE_RATIO });
    observer.observe(tab);
    return () => observer.disconnect();
  }, [phoneLayout]);
  const phoneBadges = phoneLayout && fullyVisible;
  // Short close delay so cursor moving through the gap between the tab and
  // the popover below doesn't flicker the popover shut. The popover itself
  // is `pointer-events-none`, so it can't re-enter the button — the delay
  // is the only UX-safe way to give the reader time to parse mini cards.
  const closeTimerRef = useRef<number | null>(null);
  const openPopover = useCallback(() => {
    if (closeTimerRef.current != null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
    // Peek wins over incoming when both apply — peek is the more relevant
    // affordance while the local player is actively choosing targets.
    setHoverPopover(showPeekOnHover ? "peek" : showIncomingOnHover ? "incoming" : "none");
  }, [showPeekOnHover, showIncomingOnHover]);
  const scheduleClosePopover = useCallback(() => {
    if (closeTimerRef.current != null) window.clearTimeout(closeTimerRef.current);
    closeTimerRef.current = window.setTimeout(() => {
      setHoverPopover("none");
      closeTimerRef.current = null;
    }, 180);
  }, []);
  useEffect(() => () => {
    if (closeTimerRef.current != null) window.clearTimeout(closeTimerRef.current);
  }, []);
  // When targeting state changes mid-hover, the open popover may no longer
  // apply (e.g., player committed a target while hovering). Close so the
  // next mouseenter recomputes which popover should open.
  useEffect(() => {
    if (!hoverEnabled && hoverPopover !== "none") setHoverPopover("none");
  }, [hoverEnabled, hoverPopover]);
  const player = gameState?.players[playerId];
  // Ticks with the damage animation rather than at snapshot commit, in step with
  // the seat's `LifeTotal` above it.
  const displayedLife = useDisplayedLife(playerId);
  const lifeTitle = lifeReadoutTitle(t, displayedLife);
  // The comfortable two-row tab draws the bar under its name row; the compact
  // single row has no room for one and keeps the number alone. Either way, above the starting total the number takes the top layer colour and its
  // accessible name states the surplus, as `LifeTotal` does.
  const tabBarModel = lifeBarModel(displayedLife);
  const tabNumberColor = tabBarModel?.numberColorHex ?? null;
  // The bar must not make the tab taller: every extra pixel of this strip comes
  // out of the focused opponent's board.
  const lifeBarFits = useLifeBarFits();
  const tabBarShown = !compact && lifeBarFits && tabBarModel !== null;
  // The number's tier colour never depends on whether a bar can be drawn: it is the
  // engine's tier, which an infinite total carries without a bar.
  const tabNumberClass = lifeTierClass(displayedLife);
  const lifeAriaLabel =
    tabBarModel && tabBarModel.surplus > 0
      ? t("lifeTotal.surplus", {
          life: formatLifeReadout(displayedLife),
          surplus: tabBarModel.surplus,
        })
      : lifeTitle;
  const isDisconnected = useMultiplayerStore((s) => s.disconnectedPlayers.has(playerId));
  const isOnline = useMultiplayerStore((s) => s.connectionStatus) !== "disconnected";
  const avatarIdentity = useMultiplayerStore((s) => s.playerAvatars.get(playerId) ?? null);
  const counts = useMemo(() => {
    if (!gameState || compact) return { creatures: 0, lands: 0, other: 0 };
    const objects = gameState.battlefield
      .map((id) => gameState.objects[id])
      .filter(Boolean)
      .filter((obj) => obj.controller === playerId);
    const partition = partitionByType(objects);
    return {
      creatures: partition.creatures.length,
      lands: partition.lands.length,
      other: partition.support.length + partition.planeswalkers.length + partition.other.length,
    };
  }, [compact, gameState, playerId]);

  // Hoisted above the early return (rules-of-hooks).
  const designations = usePlayerDesignations(playerId);

  // Player-attached Auras (Curses, Paradox Haze — anything with `Enchant player`).
  // Surfaced as a corner badge so it stays visible in both density modes and
  // never competes with the inline `statusCluster` for width on 3-4 player
  // rails. Hover → portaled `AurasHoverPreview`
  // (same component the 1v1 EnchantmentsBadge uses); click → opens the
  // full `PlayerEnchantmentsDialog` via `setEnchantmentsDialogPlayer`.
  // The badge is a `role="button"` span — `OpponentTab` is itself a
  // `<button>`, so a real nested `<button>` would be invalid HTML.
  // Mirrors the kick-affordance pattern (lines ~640).
  const auraIds = useGameStore(
    (s) => s.gameState?.derived?.auras_attached_to_player?.[String(playerId)] ?? EMPTY_OBJECT_IDS,
  );
  const hasActionableAura = useHasActionableAura(auraIds);
  const setEnchantmentsDialogPlayer = useUiStore((s) => s.setEnchantmentsDialogPlayer);
  const auraBadgeRef = useRef<HTMLSpanElement>(null);
  const [auraHoverOpen, setAuraHoverOpen] = useState(false);
  const auraCloseTimerRef = useRef<number | null>(null);
  const onAuraEnter = useCallback(() => {
    if (auraCloseTimerRef.current != null) {
      window.clearTimeout(auraCloseTimerRef.current);
      auraCloseTimerRef.current = null;
    }
    setAuraHoverOpen(true);
  }, []);
  const onAuraLeave = useCallback(() => {
    if (auraCloseTimerRef.current != null) window.clearTimeout(auraCloseTimerRef.current);
    // Same 80ms tolerance the 1v1 EnchantmentsBadge uses to absorb cursor
    // jitter on the badge edge.
    auraCloseTimerRef.current = window.setTimeout(() => {
      setAuraHoverOpen(false);
      auraCloseTimerRef.current = null;
    }, 80);
  }, []);
  useEffect(() => () => {
    if (auraCloseTimerRef.current != null) window.clearTimeout(auraCloseTimerRef.current);
  }, []);

  if (!player) return null;

  const handCount = player.hand.length;
  const speed = player.speed ?? 0;
  const poisonCounters = player.poison_counters;
  const radCounters = player.player_counters?.Rad ?? 0;
  const experienceCounters = player.player_counters?.Experience ?? 0;
  const isPhasedOut = player.status?.type === "PhasedOut";

  const opponentName = getOpponentDisplayName(playerId);
  const label = ally ? t("opponentHud.ally") : opponentName;

  // Two-step click for player-targeting (Option B at the tab level):
  //   - Unfocused tab click → focus this opponent (navigate).
  //   - Focused + targetable click → commit target on the player (commit).
  //   - Focused + not targetable click → no-op (already viewing).
  // The visual affordance reflects which step the next click will perform:
  // dashed lime on any targetable opponent (the same "you could pick this"
  // mark the board and zones use), but the prominent commit-ready treatment
  // (pointer cursor, stronger border) appears only when also focused — so the
  // user gets clear "the next click commits" feedback before they pull the
  // trigger.
  const commitReady = isValidTarget && isFocused;
  const borderClass = commitReady
    ? "border-lime-300/80 border-dashed bg-lime-950/50 ring-1 ring-lime-300/70 cursor-pointer"
    : isValidTarget
      ? "border-lime-400/50 border-dashed bg-lime-950/30 ring-1 ring-lime-300/35"
      // The outline says whose side the turn is on; the seat colour fill below
      // says whose seat it is.
      : turnTone === "rose"
        ? "border-rose-300/70 bg-slate-950/70"
      : turnTone === "emerald"
        ? "border-emerald-300/70 bg-slate-950/70"
        : ally
          ? isFocused
            ? "border-emerald-400/40 bg-emerald-950/40 ring-1 ring-emerald-300/30"
            : "border-emerald-700/40 bg-slate-950/70 hover:border-emerald-400/40 hover:bg-slate-900/72"
          : isFocused
            ? "border-amber-400/40 bg-amber-950/38 ring-1 ring-amber-300/30"
            : "border-white/10 bg-slate-950/70 hover:border-white/20 hover:bg-slate-900/72";
  const waitingReasonText = isWaitingOnThem
    ? t(`status.reason.${reason?.id ?? "thinking"}`, reason?.params)
    : null;

  const ariaLabel = commitReady
    ? t("opponentHud.targetPlayer", { name: label })
    : isValidTarget
      ? t("opponentHud.viewBoardThenTarget", { name: label })
      : t("opponentHud.viewBoard", { name: label });
  const titleTooltip = commitReady
    ? t("opponentHud.clickToTarget", { name: label })
    : isValidTarget
      ? t("opponentHud.clickToViewThenTarget", { name: label })
      : t("opponentHud.clickToViewBoard", { name: label });
  const onTabClick = commitReady ? onTargetPlayer : onSelectFocus;
  // Inline badges share the tab's tap unless it is already focused and not a target.
  const badgeTouch = isFocused && !isValidTarget ? "toggle" : "ignore";
  const liveSizeClass = splitOverview
    ? "max-w-[12rem] min-w-[4.75rem] flex-1"
    : "max-w-[16rem] min-w-[5.5rem] flex-1";

  // A legal-target tab keeps its dashed lime affordance even on the active
  // turn; the seat fill is a turn mark, not a target mark.
  const showTurnFill = turnActive && !isValidTarget;
  // Shared pieces so the comfortable (two-row) and compact (single-row) layouts
  // render identical content without duplication — only their arrangement differs.
  const nameSpan = (
    <span className="flex min-w-0 flex-1 items-center justify-center gap-1">
      <span
        data-opponent-tab-name=""
        className={`min-w-0 truncate text-center text-[9px] font-semibold uppercase tracking-[0.1em] @min-[11rem]:text-[10px] @min-[11rem]:tracking-[0.18em] ${showTurnFill ? "font-bold @min-[11rem]:text-[11px]" : ""}`}
        style={{ color: showTurnFill ? "#f8fafc" : seatColor }}
      >
        {label}
      </span>
    </span>
  );

  const poisonBadge = poisonCounters > 0
    ? <PoisonCounterBadge key="poison" playerId={playerId} value={poisonCounters} touch={badgeTouch} />
    : null;
  const badges = [
    phoneBadges ? poisonBadge : null,
    player.has_no_life_total && hordeMeta && hordeMeta.rules.length > 0
      ? <HordeRulesBadge key="horde" deckLabel={hordeMeta.label} rules={hordeMeta.rules} /> : null,
    designations.isMonarch ? <MonarchBadge key="monarch" touch={badgeTouch} /> : null,
    designations.hasInitiative ? <InitiativeBadge key="initiative" touch={badgeTouch} /> : null,
    designations.hasCityBlessing ? <CityBlessingBadge key="city" touch={badgeTouch} /> : null,
    designations.hasEnduringStory ? <EnduringStoryBadge key="story" touch={badgeTouch} /> : null,
    designations.dungeonRoom ? <DungeonBadge key="dungeon" room={designations.dungeonRoom} /> : null,
    designations.ringLevel > 0 ? (
      <CounterBadge
        key="ring"
        kind="ring"
        value={designations.ringLevel}
        ringBearerName={designations.ringBearerName}
        touch={badgeTouch}
      />
    ) : null,
    designations.energy > 0 ? <CounterBadge key="energy" kind="energy" value={designations.energy} touch={badgeTouch} /> : null,
    phoneBadges ? null : poisonBadge,
    radCounters > 0 ? <CounterBadge key="rad" kind="rad" value={radCounters} touch={badgeTouch} /> : null,
    experienceCounters > 0 ? <CounterBadge key="experience" kind="experience" value={experienceCounters} touch={badgeTouch} /> : null,
    speed > 0 ? <CounterBadge key="speed" kind="speed" value={speed} touch={badgeTouch} /> : null,
    ...designations.unboundedFamilies.map((u) => (
      <UnboundedBadge key={u.family} family={u.family} published touch={badgeTouch} />
    )),
  ].filter((badge) => badge !== null);

  const companionBadge = !compact && !isEliminated && !isPhasedOut && player.companion != null
    ? <StatusBadge key="companion" label={t("badges.companion")} tone={player.companion.used ? "neutral" : "amber"}
        description={phoneBadges ? t(player.companion.used ? "zone.companionTitleUsed" : "zone.companionTitle", { name: player.companion.card.card.name }) : undefined} />
    : null;

  const statusCluster = (
    <div className={`flex shrink-0 items-center gap-1 ${phoneBadges && badges.length > 0 ? "min-h-6" : ""}`}>
      {/* Tabbed layout: the active player's tab names the step. A narrow tab
          drops it (the mock-up hides the chip on narrow panes too), as does one
          where it would shorten the name; the strip on the shown board still
          names it. */}
      {isTheirTurn && phase ? (
        <span
          ref={yieldStepChipToName}
          data-testid={`opponent-tab-step-${playerId}`}
          className="hidden shrink-0 whitespace-nowrap rounded-sm border border-rose-300/40 bg-slate-950/80 px-1 py-0.5 text-[9px] font-bold uppercase tracking-[0.08em] text-rose-100 @min-[10rem]:inline-flex"
        >
          {t(`phaseShortName.${phase}`)}
        </span>
      ) : null}
      {waitingReasonText && (
        <span
          title={waitingReasonText}
          className="max-w-[6.5rem] shrink-0 truncate rounded-sm border border-amber-200/50 bg-amber-300/18 px-1 py-0.5 text-[9px] font-black uppercase tracking-[0.12em] text-amber-100"
        >
          {waitingReasonText}
        </span>
      )}
      {player.has_no_life_total ? (
        // The Horde seat has no life total — the heart + frozen `life` field
        // would read as a real (and wrong) total. Show the shared defeat-clock
        // (labeled deck count) instead.
        <HordeClockReadout playerId={playerId} size="sm" />
      ) : (
        <span data-life-total={playerId} className={`flex items-center gap-0.5 text-xs font-semibold tabular-nums @min-[10rem]:text-sm ${tabNumberClass}`}>
          <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden className="h-2.5 w-2.5 text-rose-400/90">
            <path d="M11.645 20.91l-.007-.003-.022-.012a15.247 15.247 0 01-.383-.218 25.18 25.18 0 01-4.244-3.17C4.688 15.36 2.25 12.174 2.25 8.25 2.25 5.322 4.714 3 7.688 3A5.5 5.5 0 0112 5.052 5.5 5.5 0 0116.313 3c2.973 0 5.437 2.322 5.437 5.25 0 3.925-2.438 7.111-4.739 9.256a25.175 25.175 0 01-4.244 3.17 15.247 15.247 0 01-.383.219l-.022.012-.007.004-.003.001a.752.752 0 01-.704 0l-.003-.001z" />
          </svg>
          <span
            title={lifeAriaLabel}
            aria-label={lifeAriaLabel}
            style={tabNumberColor ? { color: tabNumberColor } : undefined}
          >
            {formatLifeReadout(displayedLife)}
          </span>
        </span>
      )}
      {!phoneBadges && badges}
      {isOnline && <ConnectionDotInline disconnected={isDisconnected} />}
      <PlayerLatency playerId={playerId} />
      {onKick && !isEliminated && (
        // Stop propagation so clicking the kick affordance doesn't also fire
        // the parent button's `onClick` (focus / target select).
        <span
          role="button"
          tabIndex={0}
          aria-label={t("opponentHud.kickPlayer", { seat: playerId + 1 })}
          onClick={(e) => {
            e.stopPropagation();
            onKick();
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.stopPropagation();
              e.preventDefault();
              onKick();
            }
          }}
          className="flex h-4 w-4 cursor-pointer items-center justify-center rounded-[4px] bg-red-900/40 text-[11px] font-bold text-red-300 ring-1 ring-red-500/30 transition hover:bg-red-700/60 hover:text-red-100"
          title={t("opponentHud.kickPlayerTooltip")}
        >
          ×
        </span>
      )}
    </div>
  );

  const sizeClass = isEliminated ? "max-w-[3.25rem] flex-none shrink-0" : liveSizeClass;
  const tab = (
    <button
      ref={tabRef}
      type="button"
      onClick={onTabClick}
      disabled={isEliminated}
      aria-label={ariaLabel}
      title={titleTooltip}
      data-player-hud={String(playerId)}
      data-phased-out={isPhasedOut ? "true" : undefined}
      data-turn-active={turnActive ? "true" : undefined}
      style={showTurnFill ? turnPlateStyle(seatColor) : undefined}
      onMouseEnter={hoverEnabled ? openPopover : undefined}
      onMouseLeave={hoverEnabled ? scheduleClosePopover : undefined}
      onFocus={hoverEnabled ? openPopover : undefined}
      onBlur={hoverEnabled ? scheduleClosePopover : undefined}
      // `@container`: each tab is its own query context so its descendants
      // (avatar, name, stats) can size/reveal based on this tab's width — which
      // is the row width divided by the opponent count. `flex-1 min-w-0` lets
      // tabs shrink to share one row; `max-w` caps a tab so 1-2 opponents don't
      // balloon. Chrome (padding/gap) is fixed because container queries can't
      // target the container element itself, only its descendants.
      //
      // The cap MUST stay >= the width the full breakdown reveal needs (the
      // `@min-[15rem]` gate on row 2). With the name + life on their own row,
      // row 2 is just avatar + HAND + creatures/lands/other, which measures
      // ~14rem (~227px at the default 16px root, verified in-browser). Cap at
      // 16rem gives headroom; the reveal is gated at 15rem so a tab too narrow
      // to fit the breakdown collapses to the HAND-only tier (tap to focus).
      className={`phone-hit touch-phone:z-[1] @container relative flex min-w-0 items-center rounded-[8px] border transition-[border-color,background-color,box-shadow] duration-150 ${splitOverview ? "gap-1 px-1 py-0" : "gap-1.5 px-1.5"} ${compact && !splitOverview ? "py-0.5" : !splitOverview ? "py-1" : ""} ${phoneLayout ? "w-full" : sizeClass} ${borderClass} ${isEliminated || isPhasedOut ? "opacity-40 grayscale" : ""}`}
    >
      {isUnderAttack && (
        <>
          <UnderAttackOverlay />
          <span className="sr-only">{t("opponentHud.underAttack", { name: label })}</span>
        </>
      )}
      <OpponentAvatar
        label={label}
        avatarIdentity={avatarIdentity}
        seatColor={seatColor}
        compact={compact}
      />
      <NextUpBadge
        playerId={playerId}
        compact={compact}
        className={`absolute left-1/2 z-20 -translate-x-1/2 -translate-y-1/2 ${splitOverview ? "top-0.5" : "-top-0.5"}`}
      />
      {compact ? (
        // Compact: a single thin row — name + life (with status badges) only.
        // Trades the board-composition breakdown for vertical real-estate; the
        // player taps the tab to focus an opponent for full detail.
        <>
          {nameSpan}
          {statusCluster}
        </>
      ) : (
        // Comfortable: name + life own the top row so the name never competes
        // with the board stats for width (the source of both the varying empty
        // space and the old life-over-stat overlap); board composition (with
        // progressive disclosure) sits on the row below. `min-w-0` lets the name
        // truncate; `overflow-hidden` is a structural guard against spill.
        // With a bar, the column reaches into the tab's own padding by the bar
        // plus its gap, so the tab keeps the height it has without one.
        <div className={`flex min-w-0 flex-1 flex-col gap-0.5 overflow-hidden leading-none ${tabBarShown ? "-my-[calc(2.5px+0.0625rem)]" : ""}`}>
          <div className="flex w-full items-center justify-center gap-1">
            {nameSpan}
            {statusCluster}
          </div>

          {tabBarModel ? <LifeBarTrack model={tabBarModel} className="w-full" /> : null}

          {/* Row 2: board composition + resources, or eliminated/phased status.
              Progressive disclosure (keyed off this tab's container width): HAND
              shows once there's a little room, the full breakdown only when the
              row can fit it (~14rem); below that the player taps to focus. */}
          <div className={`flex w-full items-center justify-center gap-1.5 ${phoneBadges && companionBadge ? "min-h-[18px]" : ""}`}>
            {isEliminated ? (
              <span className="rounded-full bg-red-900/60 px-2 py-0.5 text-[10px] font-bold uppercase tracking-[0.16em] text-red-300">{t("opponentHud.out")}</span>
            ) : isPhasedOut ? (
              <span className="rounded-full bg-indigo-900/60 px-2 py-0.5 text-[10px] font-bold uppercase tracking-[0.16em] text-indigo-200">{t("opponentHud.phased")}</span>
            ) : (
              <>
                <div className="hidden shrink-0 @min-[7rem]:flex">
                  <Stat label={t("opponentHud.statHand")} value={handCount} color="text-slate-200" />
                </div>
                <div className="hidden shrink-0 items-center gap-1.5 @min-[15rem]:flex">
                  {counts.creatures > 0 && <Stat label={t("opponentHud.statCreatures")} value={counts.creatures} color="text-rose-200" />}
                  {counts.lands > 0 && <Stat label={t("opponentHud.statLands")} value={counts.lands} color="text-emerald-200" />}
                  {counts.other > 0 && <Stat label={t("opponentHud.statOther")} value={counts.other} color="text-cyan-200" />}
                </div>
                {!phoneBadges && companionBadge}
                {showMana && <ManaPoolSummary playerId={playerId} />}
              </>
            )}
          </div>
        </div>
      )}
      {/* Cross-board attacker badge — left-positioned to avoid colliding
          with the right-edge kick `×` affordance rendered above. The badge
          stays even while the peek popover is showing instead, so the
          defender doesn't lose track of incoming threats during targeting. */}
      {hasIncoming && (
        <span
          aria-label={t("opponentHud.incomingAttackers", { count: incomingAttackerIds.length })}
          className="absolute -left-1 -top-1 z-10 flex h-5 min-w-5 items-center justify-center rounded-[5px] bg-red-600 px-1 text-[10px] font-bold text-white shadow ring-1 ring-red-300"
        >
          ⚔×{incomingAttackerIds.length}
        </span>
      )}
      {auraIds.length > 0 && (
        <span
          ref={auraBadgeRef}
          role="button"
          tabIndex={0}
          data-testid={`opponent-aura-badge-${playerId}`}
          data-actionable={hasActionableAura || undefined}
          aria-label={t("enchantmentsBadge.ariaLabel", { count: auraIds.length })}
          title={t("enchantmentsBadge.tooltip", { count: auraIds.length })}
          onClick={(e) => {
            e.stopPropagation();
            setEnchantmentsDialogPlayer(playerId);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.stopPropagation();
              e.preventDefault();
              setEnchantmentsDialogPlayer(playerId);
            }
          }}
          onMouseEnter={isMobile ? undefined : onAuraEnter}
          onMouseLeave={isMobile ? undefined : onAuraLeave}
          onFocus={isMobile ? undefined : onAuraEnter}
          onBlur={isMobile ? undefined : onAuraLeave}
          className={`absolute -right-1.5 -bottom-1.5 z-10 flex h-5 min-w-5 cursor-pointer items-center justify-center rounded-full bg-gradient-to-b from-violet-500 to-violet-700 px-1 text-[10px] font-bold text-violet-50 ring-2 transition-all hover:from-violet-400 hover:to-violet-600 ${
            hasActionableAura
              ? "ring-lime-300 shadow-[0_0_16px_5px_rgba(190,242,100,0.7)]"
              : "shadow ring-violet-300/70"
          }`}
        >
          <span aria-hidden className="text-[11px] leading-none">✧</span>
          {auraIds.length > 1 ? <span className="ml-0.5 tabular-nums">×{auraIds.length}</span> : null}
        </span>
      )}
      {!isMobile && auraHoverOpen && auraBadgeRef.current && (
        <AurasHoverPreview anchorEl={auraBadgeRef.current} attachmentIds={auraIds} />
      )}
      {hoverPopover === "incoming" && tabRef.current && (
        <PortaledPopover anchorEl={tabRef.current}>
          <IncomingAttackersPopover
            attackerIds={incomingAttackerIds}
            opponentName={label}
          />
        </PortaledPopover>
      )}
      {hoverPopover === "peek" && tabRef.current && (
        <PortaledPopover anchorEl={tabRef.current}>
          <BattlefieldPeekPopover
            playerId={playerId}
            opponentName={label}
            seatColor={seatColor}
            isTargeting={isTargeting}
            legalTargetIds={legalObjectTargetIds}
          />
        </PortaledPopover>
      )}
    </button>
  );

  if (!phoneLayout) return tab;
  return (
    <div data-tap-through="" className={`relative ${sizeClass}`}>
      {tab}
      {phoneBadges && (
        <OpponentTabBadges
          playerId={playerId}
          opponentName={opponentName}
          badges={companionBadge ? [...badges, companionBadge] : badges}
          tabRef={tabRef}
          auraCount={auraIds.length}
          muted={isEliminated || isPhasedOut}
        />
      )}
    </div>
  );
}

const TAB_BADGE_PX = 16;
const TAB_MORE_PX = 17;
const TAB_GAP_PX = 1;

function OpponentTabBadges({
  playerId,
  opponentName,
  badges,
  tabRef,
  auraCount,
  muted,
}: {
  playerId: PlayerId;
  opponentName: string;
  badges: readonly ReactElement[];
  tabRef: RefObject<HTMLButtonElement | null>;
  auraCount: number;
  muted: boolean;
}) {
  const { t } = useTranslation("game");
  const rowRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row) return;
    setWidth(row.clientWidth);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(row);
    return () => observer.disconnect();
  }, []);

  const stride = TAB_BADGE_PX + TAB_GAP_PX;
  const count = badges.length;
  const hasBadges = count > 0;
  const refreshWidgetLimits = useContext(RefreshWidgetLimitsContext);
  useLayoutEffect(() => {
    if (!hasBadges || !refreshWidgetLimits) return;
    // This row is absolute: its appearance and removal don't resize the strip.
    refreshWidgetLimits();
    return refreshWidgetLimits;
  }, [hasBadges, refreshWidgetLimits]);
  const returnFocus = () => {
    tabRef.current?.focus({ preventScroll: true });
    if (tabRef.current === document.activeElement) return;
    const seatHud = document.querySelector<HTMLElement>(`div[data-player-hud="${playerId}"]`);
    if (!seatHud || seatHud.closest("[inert]")) return;
    let control = tabbableElements(seatHud)[0];
    if (!control) {
      const area = seatHud.closest("[data-focused-opponent]")?.querySelector<HTMLElement>(`[data-play-surface="${playerId}"]`);
      if (area) control = tabbableElements(area)[0];
    }
    (control ?? seatHud).focus({ preventScroll: true });
  };
  const visible = count * stride - TAB_GAP_PX <= width
    ? count
    : Math.max(0, Math.floor((width - TAB_MORE_PX) / stride));
  const hidden = count - visible;

  return (
    <div
      ref={rowRef}
      data-hud-tab-badges=""
      data-tap-through=""
      className={`absolute top-full left-px z-0 mt-px flex items-center justify-center ${muted ? "opacity-40 grayscale" : ""}`}
      style={{
        "--tab-badge-size": `${TAB_BADGE_PX}px`,
        "--tab-more-size": `${TAB_MORE_PX}px`,
        // The Aura stays in the corner, including its optional ×N count.
        right: auraCount === 0 ? 1 : auraCount === 1 ? 16 : 26 + 6 * String(auraCount).length,
      } as CSSProperties}
    >
      {hasBadges && (
        <MoreBadges
          count={hidden} label={t("badges.moreTitle", { name: opponentName })} testId="tab-more-badges" tabRef={tabRef}
          returnFocus={returnFocus}
          faces={badges.slice(0, visible).map((badge) => (
            <span aria-hidden data-hud-badge={badge.key === "companion" ? "companion" : ""} key={badge.key}>{badge}</span>
          ))}
        >
          {badges.map((badge) => (
            <div className={`flex items-start gap-2${badge.key === "dungeon" ? " flex-col" : ""}`} data-hud-badge="" key={badge.key}>{badge}</div>
          ))}
        </MoreBadges>
      )}
    </div>
  );
}

function OpponentAvatar({
  label,
  avatarIdentity,
  seatColor,
  compact = false,
}: {
  label: string;
  avatarIdentity: PlayerAvatarIdentity | null;
  seatColor: string;
  compact?: boolean;
}) {
  const avatar = usePlayerAvatarImage(avatarIdentity);
  const activeSrc = avatar.src;
  // Inner avatar visuals: real portrait when known, synthesized
  // seat-color tile with the player's initial otherwise.
  const inner = activeSrc ? (
    <>
      <img
        src={activeSrc}
        alt={label}
        className="h-full w-full object-cover"
        onError={() => avatar.advanceFailedSource(activeSrc)}
      />
      <div className="absolute inset-0 bg-gradient-to-b from-white/12 via-transparent to-black/35" />
    </>
  ) : avatarIdentity && avatar.isLoading ? null : (
    <>
      <div
        className="flex h-full w-full items-center justify-center text-[11px] font-bold text-white/90 @min-[11rem]:text-sm"
        style={{ backgroundColor: `${seatColor}55` }}
      >
        {label.charAt(0).toUpperCase()}
      </div>
      <div className="absolute inset-0 bg-gradient-to-b from-white/10 via-transparent to-black/40" />
    </>
  );

  // Avatar scales with the tab's width (container query): compact on a squeezed
  // mobile tab, full-size once the tab is comfortably wide. Smaller height here
  // is what keeps the rail short enough to clear the cards above it on mobile.
  // Compact-density mode pins it to a small fixed tile so the whole rail stays
  // a single thin row regardless of tab width.
  const tileClassName = compact
    ? "relative h-6 w-6 shrink-0 overflow-hidden rounded-md border border-white/15 bg-slate-950 shadow-[0_8px_18px_rgba(0,0,0,0.32)]"
    : "relative h-8 w-7 shrink-0 overflow-hidden rounded-md border border-white/15 bg-slate-950 shadow-[0_8px_18px_rgba(0,0,0,0.32)] @min-[11rem]:h-10 @min-[11rem]:w-9 @min-[11rem]:rounded-lg";
  const tileStyle: CSSProperties = {
    borderColor: `${seatColor}cc`,
    boxShadow: `0 0 0 1px ${seatColor}55, 0 8px 18px rgba(0,0,0,0.32), 0 0 14px ${seatColor}2e`,
  };

  if (!activeSrc) {
    return <div className={tileClassName} style={tileStyle} title={label}>{inner}</div>;
  }

  return (
    <AvatarHoverPreview
      avatarUrl={activeSrc}
      label={label}
      seatColor={seatColor}
      title={label}
      className={tileClassName}
      style={tileStyle}
      onAvatarError={avatar.advanceFailedSource}
    >
      {inner}
    </AvatarHoverPreview>
  );
}

function ConnectionDotInline({ disconnected }: { disconnected: boolean }) {
  const { t } = useTranslation("game");
  return (
    <span
      className={`inline-block h-2 w-2 rounded-full ring-1 ring-white/20 ${disconnected ? "bg-red-500 animate-pulse" : "bg-emerald-400"}`}
      title={disconnected ? t("opponentHud.disconnected") : t("opponentHud.connected")}
    />
  );
}

function PortaledPopover({ anchorEl, children }: { anchorEl: HTMLElement; children: React.ReactNode }) {
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const stableCountRef = useRef(0);

  useEffect(() => {
    stableCountRef.current = 0;
    let prevLeft = 0;
    let prevTop = 0;
    let rafId: number;

    function poll() {
      const rect = anchorEl.getBoundingClientRect();
      const left = rect.left + rect.width / 2;
      const top = rect.bottom + 8;
      const changed = Math.abs(left - prevLeft) > 0.5 || Math.abs(top - prevTop) > 0.5;
      prevLeft = left;
      prevTop = top;
      stableCountRef.current = changed ? 0 : stableCountRef.current + 1;
      setPos({ left, top });

      if (stableCountRef.current < 10) {
        rafId = requestAnimationFrame(poll);
      }
    }

    rafId = requestAnimationFrame(poll);
    return () => cancelAnimationFrame(rafId);
  }, [anchorEl]);

  if (!pos) return null;

  return createPortal(
    <div
      className="pointer-events-none fixed z-40"
      style={{ left: pos.left, top: pos.top, transform: "translateX(-50%)" }}
    >
      {children}
    </div>,
    document.body,
  );
}

// Labels are a single compact px size on purpose: a wider-label tier would
// inflate the full breakdown past the tab cap (px labels don't scale with the
// rem cap), re-triggering the life-over-HAND overlap. Width budget for the
// reveal gate / cap above is sized against this size.
function Stat({ label, value, color }: { label: string; value: number; color: string }) {
  return (
    <div className="flex flex-col items-center leading-none">
      <span className="mb-0.5 text-[8px] font-medium uppercase tracking-[0.12em] text-white/40">{label}</span>
      <span className={`text-xs font-semibold tabular-nums ${color}`}>{value}</span>
    </div>
  );
}

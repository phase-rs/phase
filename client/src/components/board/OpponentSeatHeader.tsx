import { turnPlateStyle } from "../hud/turnPlate.ts";
import { useCallback, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import { usePlayerDesignations } from "../../hooks/usePlayerDesignations.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useHordeDeckMeta } from "../../hooks/useHordeDeckMeta.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getOpponentDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import {
  getWaitingForPlayerChoiceIds,
  isEmperorAllySeat,
  isEmperorSeat,
  isEnemySeat,
  isStarAllySeat,
  isTeammateSeat,
} from "../../viewmodel/gameStateView.ts";
import { seatTurnTone } from "../../viewmodel/stateDisplay.ts";
import { LifeBar } from "../controls/LifeBar.tsx";
import { LifeTotal } from "../controls/LifeTotal.tsx";
import {
  CityBlessingBadge,
  ConditionBadge,
  CounterBadge,
  DungeonBadge,
  EnduringStoryBadge,
  HordeRulesBadge,
  InitiativeBadge,
  MonarchBadge,
  PendingSpellBadge,
  PoisonCounterBadge,
  StatusBadge,
  UnboundedBadge,
} from "../hud/HudBadges.tsx";
import { AvatarHoverPreview } from "../hud/AvatarHoverPreview.tsx";
import { EnchantmentsBadge } from "../hud/EnchantmentsBadge.tsx";
import { KickConfirmDialog } from "../hud/KickConfirmDialog.tsx";
import { NextUpBadge } from "../hud/NextUpBadge.tsx";
import { PlayerLatency } from "../hud/PlayerLatency.tsx";

interface OpponentSeatHeaderProps {
  playerId: PlayerId;
  compact?: boolean;
  onKickPlayer?: (playerId: PlayerId) => void;
}

export function OpponentSeatHeader({ playerId, compact = false, onKickPlayer }: OpponentSeatHeaderProps) {
  const { t } = useTranslation("game");
  const [kickOpen, setKickOpen] = useState(false);
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const dispatch = useGameDispatch();
  const seatColor = getSeatColor(playerId, gameState?.seat_order);
  const avatarIdentity = useMultiplayerStore((s) => s.playerAvatars.get(playerId) ?? null);
  const avatar = usePlayerAvatarImage(avatarIdentity);
  const disconnected = useMultiplayerStore((s) => s.disconnectedPlayers.has(playerId));
  const isOnline = useMultiplayerStore((s) => s.connectionStatus) !== "disconnected";
  const designations = usePlayerDesignations(playerId);
  const player = gameState?.players[playerId];
  const label = getOpponentDisplayName(playerId);
  // The Horde deck's engine-authored rules summary (undefined outside Horde).
  const hordeMeta = useHordeDeckMeta();
  const activeAvatarSrc = avatar.src;

  const canActForWaitingState = useCanActForWaitingState();
  // Same authority + actor gate as PlayerHud / OpponentHud — this header is the
  // split-board seat surface, so it must offer exactly the same seats.
  const isValidPlayerTarget =
    canActForWaitingState && getWaitingForPlayerChoiceIds(waitingFor).includes(playerId);
  // CR 805.4a: every seat of a shared turn is marked, emerald for a teammate and
  // rose for an opponent.
  const stateDisplay = useStateDisplay();
  const turnTone = seatTurnTone(stateDisplay, playerId);
  const turnActive = turnTone !== null;
  // Team display shares legacy OpponentHud's authority (`isTeammateSeat`,
  // perspective seat included) so both views agree in every state.
  const localPlayerId = usePerspectivePlayerId();
  const isTeammate = isTeammateSeat(gameState, localPlayerId, playerId);
  const isEmperorAlly = isEmperorAllySeat(gameState, localPlayerId, playerId);
  const isEmperor = isEmperorSeat(gameState, playerId);
  const isEnemy = isEnemySeat(gameState, localPlayerId, playerId);
  const isStarAlly = isStarAllySeat(gameState, localPlayerId, playerId);
  const isUnderAttack = gameState?.combat?.attackers.some(
    (attacker) => attacker.attack_target.type === "Player" && attacker.attack_target.data === playerId,
  ) ?? false;
  const isPhasedOut = player?.status?.type === "PhasedOut";
  const poisonCounters = player?.poison_counters ?? 0;
  const radCounters = player?.player_counters?.Rad ?? 0;
  const experienceCounters = player?.player_counters?.Experience ?? 0;
  const speed = player?.speed ?? 0;

  const choosePlayerTarget = useCallback(() => {
    if (!isValidPlayerTarget) return;
    dispatch({ type: "ChooseTarget", data: { target: { Player: playerId } } });
  }, [dispatch, isValidPlayerTarget, playerId]);

  if (!player) return null;

  const rootChrome = compact
    ? "h-[var(--game-seat-header-height,1.85rem)] gap-1 px-1 py-0.5"
    : "h-[var(--game-seat-header-height,2.25rem)] gap-1.5 px-1.5 py-1";
  const avatarSize = compact ? "h-6 w-6 text-[10px]" : "h-7 w-7 text-[11px]";
  const labelWidth = compact ? "max-w-[5.75rem]" : "max-w-[11rem]";
  const badgeScale = compact ? "[&>*]:scale-[0.62]" : "[&>*]:scale-75";
  const identityWidth = compact ? "w-[min(72%,18rem)]" : "w-[min(64%,28rem)]";
  const rootTargetChrome = isValidPlayerTarget
    ? "cursor-pointer hover:border-lime-300/70 hover:bg-lime-950/45 hover:shadow-[0_0_24px_rgba(163,230,53,0.22)]"
    : "";
  // Turn mark: the active seat's name plate is filled below; an opposing active
  // seat keeps the rose opponent border as its secondary cue. A legal target
  // keeps its dashed lime affordance instead of the fill.
  const showTurnFill = turnActive && !isValidPlayerTarget;
  // The root color treatment is one mutually exclusive selection, mirroring
  // OpponentHud's borderClass: target > turn > teammate > default. The
  // valid-target ring and hover/cursor affordances stay orthogonal (appended
  // below), so the target arm keeps the default base — the ring, not a fill,
  // marks a legal target. Exactly one arm applies, so competing border/bg
  // pairs can never cascade against each other again.
  const rootStateChrome = isValidPlayerTarget
    ? "border-white/8 bg-slate-950/64"
    // The outline says whose side the turn is on; the seat colour fill below
    // says whose seat it is.
    : turnTone === "rose"
      ? "border-rose-300/70 bg-slate-950/64"
    : turnTone === "emerald"
      ? "border-emerald-300/70 bg-slate-950/64"
      : isTeammate || isEmperorAlly
        ? "border-emerald-400/40 bg-emerald-950/25"
        : "border-white/8 bg-slate-950/64";

  return (
    <div
      className={`game-scaled-chrome relative z-10 flex min-w-0 items-center justify-end rounded-sm border shadow-[0_8px_18px_rgba(0,0,0,0.24)] backdrop-blur-md transition-[background-color,border-color,box-shadow] duration-150 ${rootChrome} ${rootStateChrome} ${rootTargetChrome} ${
        isValidPlayerTarget ? "border-dashed ring-1 ring-lime-300/60" : ""
      }`}
      data-testid={`opponent-seat-header-${playerId}`}
      data-player-hud={String(playerId)}
      data-turn-active={turnActive ? "true" : undefined}
      style={showTurnFill
        ? {
            zoom: "var(--split-chrome-scale, var(--screen-scale))",
            borderTopColor: `${seatColor}aa`,
            boxShadow: `inset 0 -3px 0 ${seatColor}, inset 0 0 20px ${seatColor}44`,
          }
        : { borderTopColor: `${seatColor}aa`, zoom: "var(--split-chrome-scale, var(--screen-scale))" }}
    >
      <NextUpBadge
        playerId={playerId}
        compact={compact}
        className="absolute left-1/2 top-0.5 z-30 -translate-x-1/2 -translate-y-1/2"
      />
      {isValidPlayerTarget ? (
        <button
          type="button"
          data-hud-target=""
          className="absolute inset-0 z-0 cursor-pointer rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-lime-200/75 focus-visible:ring-offset-1 focus-visible:ring-offset-slate-950"
          onClick={choosePlayerTarget}
          aria-label={t("opponentHud.targetPlayer", { name: label })}
          title={t("opponentHud.clickToTarget", { name: label })}
        />
      ) : null}
      <div
        className={`pointer-events-none absolute left-1/2 top-1/2 z-10 flex min-w-0 ${identityWidth} -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-lg ${compact ? "gap-1" : "gap-1.5"}`}
        data-turn-active={turnActive ? "true" : undefined}
        style={showTurnFill ? turnPlateStyle(seatColor) : undefined}
      >
        {activeAvatarSrc ? (
          // Portrait-preview on hover, matching the 1v1 OpponentHud avatar. The
          // enclosing identity block is pointer-events-none, so the tile must
          // re-enable pointer events to receive hover — except while this seat is
          // a legal target, where the header's full-area target button must win.
          <AvatarHoverPreview
            avatarUrl={activeAvatarSrc}
            label={label}
            seatColor={seatColor}
            title={isValidPlayerTarget ? t("opponentHud.clickToTarget", { name: label }) : label}
            className={`relative flex shrink-0 items-center justify-center overflow-hidden rounded-md border bg-slate-950 font-bold text-white transition ${avatarSize} ${
              isValidPlayerTarget ? "pointer-events-none outline-2 outline-dashed outline-lime-300" : "pointer-events-auto"
            }`}
            style={{ borderColor: `${seatColor}cc`, backgroundColor: `${seatColor}44` }}
            onAvatarError={avatar.advanceFailedSource}
          >
            <img
              src={activeAvatarSrc}
              alt={label}
              className="h-full w-full object-cover"
              onError={() => avatar.advanceFailedSource(activeAvatarSrc)}
            />
            {isUnderAttack && <span className="absolute inset-0 rounded-md ring-2 ring-red-400/70" />}
          </AvatarHoverPreview>
        ) : (
          <div
            className={`relative flex shrink-0 items-center justify-center overflow-hidden rounded-md border bg-slate-950 font-bold text-white transition ${avatarSize} ${
              isValidPlayerTarget ? "outline-2 outline-dashed outline-lime-300" : ""
            }`}
            style={{ borderColor: `${seatColor}cc`, backgroundColor: `${seatColor}44` }}
            title={label}
          >
            {avatarIdentity && avatar.isLoading ? null : label.charAt(0).toUpperCase()}
            {isUnderAttack && <span className="absolute inset-0 rounded-md ring-2 ring-red-400/70" />}
          </div>
        )}

        <div className={`flex min-w-0 shrink items-center justify-center ${compact ? "gap-1" : "gap-1.5"}`}>
          <div className="flex min-w-0 flex-col items-stretch">
          <div className={`flex min-w-0 items-center justify-center ${compact ? "gap-1" : "gap-1.5"}`}>
          <span
            className={`min-w-0 truncate text-center font-bold uppercase tracking-[0.16em] ${showTurnFill ? "text-[11px]" : "text-[10px]"} ${labelWidth}`}
            title={label}
            style={{ color: showTurnFill ? "#f8fafc" : seatColor }}
          >
            {label}
          </span>
          {isTeammate || isStarAlly || isEmperorAlly ? (
            <span className="shrink-0 rounded-sm border border-emerald-300/50 bg-emerald-400/15 px-1 py-px text-[8px] font-black uppercase tracking-[0.14em] text-emerald-200">
              {t("opponentHud.ally")}
            </span>
          ) : isEnemy ? (
            <span className="shrink-0 rounded-sm border border-rose-300/50 bg-rose-400/15 px-1 py-px text-[8px] font-black uppercase tracking-[0.14em] text-rose-200">
              {t("opponentHud.enemy")}
            </span>
          ) : null}
          {isEmperor ? (
            <span className="shrink-0 rounded-sm border border-amber-300/50 bg-amber-400/15 px-1 py-px text-[8px] font-black uppercase tracking-[0.14em] text-amber-200">
              {t("opponentHud.emperor")}
            </span>
          ) : null}
          {isOnline && (
            <span
              className={`h-1.5 w-1.5 shrink-0 rounded-full ${disconnected ? "bg-red-500" : "bg-emerald-400"}`}
              title={disconnected ? t("opponentHud.disconnected") : t("opponentHud.connected")}
            />
          )}
          {/* The enclosing identity block is pointer-events-none, so the clock
              needs the same conditional override as the badge cluster below:
              hoverable (tooltips work) except while this seat is a legal
              target, where the header's full-area target button must win. */}
          <div className={isValidPlayerTarget ? "pointer-events-none" : "pointer-events-auto"}>
            <LifeTotal playerId={playerId} size="sm" hideLabel pop />
          </div>
          </div>
          <LifeBar playerId={playerId} />
          </div>
          <PlayerLatency playerId={playerId} />
          {/* The enclosing identity block is pointer-events-none (so the
              header's full-area target button owns clicks while this seat is a
              legal target). Re-enable pointer events on the badge cluster so the
              enchantments badge is hoverable/clickable and the counter/condition
              tooltips fire — except while targeting, where the target button
              must win. Mirrors the avatar's pointer-events gating above. */}
          <div className={`flex min-w-0 max-w-[9rem] shrink items-center justify-end gap-0.5 overflow-hidden ${badgeScale} [&>*]:origin-right ${isValidPlayerTarget ? "pointer-events-none" : "pointer-events-auto"}`}>
            {/* Player-attached Auras (Curse cycle, Paradox Haze — anything
                with `Enchant player`). Reads the engine's `auras_attached_to_player`
                projection; brings the split seat header to parity with the
                legacy 1v1/tab HUDs, which already surface curses. */}
            {player.has_no_life_total && hordeMeta ? (
              <HordeRulesBadge deckLabel={hordeMeta.label} rules={hordeMeta.rules} />
            ) : null}
            <EnchantmentsBadge playerId={playerId} />
            {/* The badges sit in no control: the target button is a
                full-header overlay behind this row, and this row stops taking
                pointer events while the button shows, so a tap on a badge never
                also targets the seat. A tap on a badge shows its explanation. */}
            {designations.isMonarch ? <MonarchBadge touch="toggle" /> : null}
            {designations.hasInitiative ? <InitiativeBadge touch="toggle" /> : null}
            {designations.hasCityBlessing ? <CityBlessingBadge touch="toggle" /> : null}
            {designations.hasEnduringStory ? <EnduringStoryBadge touch="toggle" /> : null}
            {designations.dungeonRoom ? (
              <DungeonBadge room={designations.dungeonRoom} />
            ) : null}
            {designations.ringLevel > 0 ? (
              <CounterBadge
                kind="ring"
                value={designations.ringLevel}
                ringBearerName={designations.ringBearerName}
                touch="toggle"
              />
            ) : null}
            {designations.energy > 0 ? (
              <CounterBadge kind="energy" value={designations.energy} touch="toggle" />
            ) : null}
            {poisonCounters > 0 ? (
              <PoisonCounterBadge playerId={playerId} value={poisonCounters} touch="toggle" />
            ) : null}
            {radCounters > 0 ? <CounterBadge kind="rad" value={radCounters} touch="toggle" /> : null}
            {experienceCounters > 0 ? (
              <CounterBadge kind="experience" value={experienceCounters} touch="toggle" />
            ) : null}
            {speed > 0 ? <CounterBadge kind="speed" value={speed} touch="toggle" /> : null}
            {designations.pendingSpellModifiers.length > 0
            || designations.pendingSpellReductions.length > 0 ? (
              <PendingSpellBadge
                modifiers={designations.pendingSpellModifiers}
                reductions={designations.pendingSpellReductions}
                touch="toggle"
              />
            ) : null}
            {designations.statusConditions.map((condition, i) => (
              <ConditionBadge
                key={`${condition.kind.type}-${condition.source ?? "x"}-${i}`}
                condition={condition}
                touch="toggle"
              />
            ))}
            {designations.unboundedFamilies.map(
              (u) => <UnboundedBadge key={u.family} family={u.family} published touch="toggle" />,
            )}
            {isPhasedOut ? <StatusBadge label={t("player.phasedOut")} tone="neutral" /> : null}
            {player.companion ? <StatusBadge label={t("badges.companion")} /> : null}
          </div>
        </div>
      </div>

      {onKickPlayer && (
        <button
          type="button"
          className={`${isValidPlayerTarget ? "" : "touch-hit "}relative z-20 flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-full bg-red-950/70 text-[12px] font-bold text-red-200 ring-1 ring-red-400/30 hover:bg-red-800`}
          aria-label={t("opponentHud.kickPlayer", { seat: playerId + 1 })}
          title={t("opponentHud.kickPlayerTooltip")}
          onClick={(event) => {
            event.stopPropagation();
            setKickOpen(true);
          }}
        >
          ×
        </button>
      )}

      {createPortal(
        <KickConfirmDialog
          isOpen={kickOpen}
          playerLabel={label}
          onConfirm={() => {
            onKickPlayer?.(playerId);
            setKickOpen(false);
          }}
          onCancel={() => setKickOpen(false)}
        />,
        document.body,
      )}
    </div>
  );
}

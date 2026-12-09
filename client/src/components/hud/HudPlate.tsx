import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import type { PlayerAvatarIdentity } from "../../services/playerAvatars.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { AvatarHoverPreview } from "./AvatarHoverPreview.tsx";
import { UnderAttackOverlay } from "./UnderAttackOverlay.tsx";

type HudTone = "neutral" | "emerald" | "rose" | "cyan" | "amber";

interface HudPlateProps {
  label: string;
  tone?: HudTone;
  onClick?: () => void;
  children: ReactNode;
  trailing?: ReactNode;
  cornerBadge?: ReactNode;
  /** When true, apply the active-turn treatment. */
  active?: boolean;
  /** Per-seat identity color. Rendered as a small dot adjacent to the label
   *  — orthogonal to `tone` (which encodes game-state: turn, target). */
  seatColor?: string;
  /** Passive imposed state: one or more creatures are attacking this player. */
  underAttack?: boolean;
  /** Semantic gameplay avatar identity for this exact player seat. */
  avatarIdentity?: PlayerAvatarIdentity | null;
  /** When set, the plate renders a fuchsia debug-highlight ring iff this
   *  player matches `useUiStore.debugHighlightedPlayerId`. Threaded through
   *  by both `PlayerHud` and `OpponentHud`; absence means the plate never
   *  participates in debug highlighting. */
  playerId?: PlayerId;
  density?: "default" | "compact";
  /** The seat's life readout, on the name's row (mock-up `life-bar.html`). */
  life?: ReactNode;
  /** The life bar, directly under the name row, as wide as the row. */
  lifeBar?: ReactNode;
}

const TONE_CLASSES: Record<HudTone, string> = {
  neutral: "border-white/12 bg-slate-950/90 text-slate-100 shadow-[0_1px_0_rgba(255,255,255,0.05)]",
  emerald: "border-emerald-400/28 bg-emerald-950/72 text-emerald-50 shadow-[0_1px_0_rgba(255,255,255,0.05)]",
  rose: "border-rose-400/28 bg-rose-950/72 text-rose-50 shadow-[0_1px_0_rgba(255,255,255,0.05)]",
  cyan: "border-cyan-400/32 bg-cyan-950/72 text-cyan-50 shadow-[0_1px_0_rgba(255,255,255,0.05)]",
  amber: "border-amber-400/28 bg-amber-950/72 text-amber-50 shadow-[0_1px_0_rgba(255,255,255,0.05)]",
};

const ACTIVE_TURN_CLASSES: Record<HudTone, string> = {
  neutral: "border-white/35 ring-1 ring-white/40 shadow-[0_0_0_1px_rgba(255,255,255,0.16),0_0_24px_rgba(226,232,240,0.22)]",
  emerald: "border-emerald-300/60 ring-1 ring-emerald-300/60 shadow-[0_0_0_1px_rgba(110,231,183,0.18),0_0_26px_rgba(16,185,129,0.34)]",
  rose: "border-rose-300/62 ring-1 ring-rose-300/60 shadow-[0_0_0_1px_rgba(253,164,175,0.18),0_0_26px_rgba(244,63,94,0.34)]",
  cyan: "border-cyan-300/62 ring-1 ring-cyan-300/60 shadow-[0_0_0_1px_rgba(103,232,249,0.18),0_0_26px_rgba(34,211,238,0.34)]",
  amber: "border-amber-300/62 ring-1 ring-amber-300/60 shadow-[0_0_0_1px_rgba(252,211,77,0.18),0_0_26px_rgba(245,158,11,0.34)]",
};

export function HudPlate({
  label,
  tone = "neutral",
  onClick,
  children,
  trailing,
  cornerBadge,
  active = false,
  seatColor,
  underAttack = false,
  avatarIdentity,
  playerId,
  density = "default",
  life,
  lifeBar,
}: HudPlateProps) {
  const { t } = useTranslation("game");
  const avatar = usePlayerAvatarImage(avatarIdentity ?? null);
  const hasAvatarIdentity = avatarIdentity != null;
  const Component = onClick ? "button" : "div";
  const activeChrome = active ? ` ${ACTIVE_TURN_CLASSES[tone]}` : "";
  const isDebugHighlighted = useUiStore(
    (s) => playerId != null && s.debugHighlightedPlayerId === playerId,
  );
  const compact = density === "compact";
  const plateChrome = compact
    ? "gap-1 rounded-lg px-1 py-0.5"
    : "gap-2 rounded-[10px] px-1.5 py-1 lg:gap-2.5 lg:px-2.5 lg:py-1.5";
  const labelClass = compact
    ? "truncate text-[8px] font-semibold uppercase tracking-[0.12em]"
    : "truncate text-[9px] font-semibold uppercase tracking-[0.18em]";
  const contentGap = compact ? "gap-0.5" : "gap-1";
  const childGap = compact ? "gap-1" : "gap-2";
  const trailingClass = compact
    ? "relative flex max-w-[36vw] shrink items-center gap-0.5 overflow-hidden [&>*]:scale-90 [&>*]:origin-center"
    : "relative flex shrink-0 items-center gap-1.5";

  const plate = (
    <Component
      type={onClick ? "button" : undefined}
      onClick={onClick}
      data-hud-plate=""
      className={`group relative inline-flex max-w-full items-center border transition-[border-color,background-color,box-shadow] duration-150 ${plateChrome} ${TONE_CLASSES[tone]}${activeChrome} ${
        onClick ? "cursor-pointer hover:border-white/30 hover:bg-slate-900/92" : ""
      }`}
    >
      {underAttack && (
        <>
          <UnderAttackOverlay />
          <span className="sr-only">{t("avatar.underAttack", { name: label })}</span>
        </>
      )}
      {isDebugHighlighted && (
        <div
          aria-hidden
          className="pointer-events-none absolute inset-0 z-30 rounded-[10px] outline-2 outline-fuchsia-300"
        />
      )}
      {cornerBadge ? (
        <div className="absolute -top-0.5 left-1/2 z-40 -translate-x-1/2 -translate-y-1/2">{cornerBadge}</div>
      ) : null}
      <div className="absolute inset-[1px] rounded-[9px] border-t border-white/8" />
      {avatar.src ? (
        <HudAvatar
          label={label}
          avatarUrl={avatar.src}
          seatColor={seatColor}
          compact={compact}
          onAvatarError={avatar.advanceFailedSource}
        />
      ) : hasAvatarIdentity ? (
        <HudAvatarFallback
          label={label}
          seatColor={seatColor}
          compact={compact}
          isLoading={avatar.isLoading}
        />
      ) : null}
      <div className={`relative flex min-w-0 flex-col items-center justify-center ${contentGap}`}>
        {/* Mock-up: one width for every name. With a bar the default plate's name
            row keeps the mock-up's 118px floor. The compact plate has none (the
            bar is hidden where it cannot be shown reliably, `useLifeBarFits`). */}
        <div data-hud-name-row="" className={`flex items-center ${contentGap} ${lifeBar ? (compact ? "min-w-0 justify-between" : "min-w-[7.4rem] justify-between") : "min-w-0 justify-center"}`}>
          {!hasAvatarIdentity && seatColor && (
            <span
              aria-hidden
              className={`${compact ? "h-2 w-2" : "h-2.5 w-2.5"} shrink-0 rounded-full ring-1 ring-black/30`}
              style={{ backgroundColor: seatColor }}
            />
          )}
          <span
            className={labelClass}
            style={seatColor ? { color: seatColor } : { color: "rgba(255,255,255,0.68)" }}
          >
            {label}
          </span>
          {life ? <div className="shrink-0">{life}</div> : null}
        </div>
        {lifeBar ? <div className="w-full min-w-0">{lifeBar}</div> : null}
        <div className={`flex min-w-0 items-center justify-center ${childGap}`}>
          {children}
        </div>
      </div>
      {trailing ? (
        <div className={trailingClass} data-hud-plate-trailing="">
          {trailing}
        </div>
      ) : null}
    </Component>
  );

  return plate;
}

function HudAvatar({
  label,
  avatarUrl,
  seatColor,
  compact,
  onAvatarError,
}: {
  label: string;
  avatarUrl: string;
  seatColor?: string;
  compact: boolean;
  onAvatarError(failedSrc: string): void;
}) {
  return (
    <AvatarHoverPreview
      avatarUrl={avatarUrl}
      label={label}
      seatColor={seatColor}
      title={label}
      className={`relative shrink-0 overflow-hidden rounded-lg border border-white/15 bg-slate-950 shadow-[0_10px_24px_rgba(0,0,0,0.35)] ${compact ? "h-8 w-7" : "h-12 w-10 lg:h-14 lg:w-12"}`}
      style={seatColor ? {
        borderColor: `${seatColor}cc`,
        boxShadow: `0 0 0 1px ${seatColor}55, 0 10px 24px rgba(0,0,0,0.35)`,
      } : undefined}
      onAvatarError={onAvatarError}
    >
      <img
        src={avatarUrl}
        alt={label}
        className="h-full w-full object-cover"
        onError={() => onAvatarError(avatarUrl)}
      />
      <div className="absolute inset-0 bg-gradient-to-b from-white/12 via-transparent to-black/32" />
    </AvatarHoverPreview>
  );
}

function HudAvatarFallback({
  label,
  seatColor,
  compact,
  isLoading,
}: {
  label: string;
  seatColor?: string;
  compact: boolean;
  isLoading: boolean;
}) {
  return (
    <div
      aria-hidden={isLoading || undefined}
      title={isLoading ? undefined : label}
      className={`relative flex shrink-0 items-center justify-center overflow-hidden rounded-lg border border-white/15 bg-slate-950 font-bold text-white/90 shadow-[0_10px_24px_rgba(0,0,0,0.35)] ${compact ? "h-8 w-7" : "h-12 w-10 lg:h-14 lg:w-12"}`}
      style={seatColor ? {
        borderColor: `${seatColor}cc`,
        backgroundColor: `${seatColor}44`,
      } : undefined}
    >
      {isLoading ? null : label.charAt(0).toUpperCase()}
    </div>
  );
}

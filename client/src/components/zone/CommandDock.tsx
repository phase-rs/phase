import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import type { GameObject, PlayerId } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useLocalizedCardName } from "../../hooks/useEngineCardData.ts";
import { useResolvedCommandZoneDisplay } from "../../hooks/useResolvedCommandZoneDisplay.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import {
  type CommanderDamageEntry,
  commandZoneBosses,
  commandZoneConspiracies,
  commandZoneLeaders,
  commanderDamageEntriesFor,
} from "../../viewmodel/commanderColumn.ts";
import { CommanderDamage } from "../board/CommanderDamage.tsx";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { BossCardZone, CommanderCardZone, ConspiracyCardZone } from "./CommanderCardZone.tsx";
import { CommandZone } from "./CommandZone.tsx";
import { KEEP_TAP_SIZE } from "../board/useFitSeatZoom.ts";
import { useCommanderReturnTile } from "./useCommanderReturnTile.ts";

/** A resize can unmount this dock and mount the same one elsewhere (the board below 1024px, the
 *  rail above it) in one commit. Whatever in it held focus hands focus to the same control of the
 *  same object in the dock that replaces it, once that commit is done. */
function useFocusFollowsDock(root: React.RefObject<HTMLElement | null>) {
  // The dock renders nothing until it has content, so its node is read after every commit.
  const last = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    last.current = root.current;
  });
  useLayoutEffect(() => {
    return () => {
      const dock = last.current;
      const active = document.activeElement;
      if (!dock || !(active instanceof HTMLElement)) return;
      // The compact panel is drawn in document.body, outside the dock it belongs to.
      const panel = active.closest(`[data-command-panel='${dock.getAttribute("data-command-dock")}']`);
      if (!dock.contains(active) && !panel) return;
      const card = active.closest("[data-object-id]");
      const id = card?.getAttribute("data-object-id");
      const role = dock.getAttribute("data-command-dock");
      const label = active.getAttribute("aria-label");
      requestAnimationFrame(() => {
        if (document.activeElement && document.activeElement !== document.body) return;
        const next = Array.from(document.querySelectorAll<HTMLElement>(`[data-command-dock='${role}']`))
          .find((candidate) => candidate !== dock && candidate.getClientRects().length > 0);
        if (!next) return;
        const scope = id ? next.querySelector<HTMLElement>(`[data-object-id='${CSS.escape(id)}']`) ?? next : next;
        const focusable = "button, [tabindex='0']";
        const same = label ? Array.from(scope.querySelectorAll<HTMLElement>(focusable)).find((el) => el.getAttribute("aria-label") === label) : undefined;
        (same ?? (scope.matches(focusable) ? scope : scope.querySelector<HTMLElement>(focusable)))?.focus();
      });
    };
  }, []);
}

interface CommandDockProps {
  playerId: PlayerId;
  /** The focused-opponent area renders mirrored (anchored to the top of the
   *  screen), so the compact popover must open downward instead of upward. */
  isMirrored: boolean;
  splitOverview?: boolean;
  /** The page's dock under the focused opponent's piles: its commander damage
   *  takes the commander card's width. */
  underPiles?: boolean;
  /** While set (the layout is being edited, or the game is reconnecting), the
   *  compact panel closes and does not open. */
  inactive?: boolean;
  /** The rail's commander home (see CommanderCardZone `railHome`). */
  railHome?: boolean;
}

/** Card-size CSS vars the dock's children read (`CommanderCardZone` → --card-*,
 *  emblems → --art-crop-*). The dock establishes its own scale context because
 *  it lives outside PlayerArea's support-column `zoneStyle`. */
function dockStyle(scale: number): React.CSSProperties {
  return {
    "--art-crop-w": `calc(var(--art-crop-base) * var(--card-size-scale) * ${scale})`,
    "--art-crop-h": `calc(var(--art-crop-base) * var(--card-size-scale) * ${scale} * 0.85)`,
    "--card-w": `calc(var(--card-base) * var(--card-size-scale) * ${scale})`,
    "--card-h": `calc(var(--card-base) * var(--card-size-scale) * ${scale} * 1.4)`,
  } as React.CSSProperties;
}

const INLINE_SCALE = 0.9;
const SPLIT_INLINE_SCALE = 0.68;
const POPOVER_SCALE = 1;

/**
 * Command zone (CR 408) rendered as a self-contained corner dock — commander
 * card(s) + tax, emblems (CR 114), and commander-damage badges — instead of
 * being interleaved into PlayerArea's battlefield support row. Two layouts,
 * resolved from the user's `commandZoneDisplay` preference:
 *  - **inline**: a bounded, always-visible vertical cluster.
 *  - **compact**: a collapsed pile (commander thumbnail + emblem/damage badges)
 *    that expands to a popover on hover/click.
 */
export function CommandDock({ playerId, isMirrored, splitOverview = false, underPiles = false, inactive = false, railHome = false }: CommandDockProps) {
  const { t } = useTranslation("game");
  const mode = useResolvedCommandZoneDisplay();
  const gameState = useGameStore((s) => s.gameState);
  const inlineRef = useRef<HTMLDivElement | null>(null);
  useFocusFollowsDock(inlineRef);

  const commandZoneLeadersForPlayer = useMemo(
    () => (gameState ? commandZoneLeaders(gameState, playerId) : []),
    [gameState, playerId],
  );
  const conspiraciesForPlayer = useMemo(
    () => (gameState ? commandZoneConspiracies(gameState, playerId) : []),
    [gameState, playerId],
  );
  const bossesForPlayer = useMemo(
    () => (gameState ? commandZoneBosses(gameState, playerId) : []),
    [gameState, playerId],
  );
  const damageEntries = useMemo(
    () => (gameState ? commanderDamageEntriesFor(gameState, playerId) : []),
    [gameState, playerId],
  );
  // Count this player's emblems for the compact badge + content gate. Mirrors
  // the filter in CommandZone (kept local rather than refactoring that
  // concurrently-edited component into a shared selector).
  const emblemCount = useMemo(() => {
    if (!gameState) return 0;
    return (gameState.command_zone ?? []).reduce((n, id) => {
      const obj = gameState.objects[id];
      return obj?.is_emblem === true && obj.controller === playerId ? n + 1 : n;
    }, 0);
  }, [gameState, playerId]);

  // Same content gate PlayerArea used for `hasSupportExtras` — render nothing
  // when the command zone is empty so it reserves no corner space.
  const hasContent =
    commandZoneLeadersForPlayer.length > 0 ||
    conspiraciesForPlayer.length > 0 ||
    bossesForPlayer.length > 0 ||
    emblemCount > 0 ||
    damageEntries.length > 0;
  if (!hasContent) return null;

  // The full cluster — rendered in exactly one place (inline body OR popover),
  // never both, so the interactive commander card is never duplicated. The
  // popover always renders at full fidelity (it's the expanded, readable view),
  // so only the inline body inherits the split-pane compaction.
  const fullContent = (split: boolean, fitCard = false, rail = false) => (
    <div className={split ? "flex flex-col items-end gap-0.5" : "flex flex-col items-end gap-1"}>
      <CommanderCardZone playerId={playerId} splitOverview={split} fitCard={fitCard} railHome={rail} inactive={inactive} />
      <ConspiracyCardZone playerId={playerId} splitOverview={split} />
      <BossCardZone playerId={playerId} splitOverview={split} />
      <CommandZone playerId={playerId} />
      <CommanderDamage playerId={playerId} compact={split} fitCard={fitCard} />
    </div>
  );

  if (mode === "inline") {
    return (
      <div
        ref={inlineRef}
        className="flex max-w-none flex-col items-end gap-1 overflow-visible"
        style={dockStyle(splitOverview ? SPLIT_INLINE_SCALE : INLINE_SCALE)}
        data-debug-label="Command"
        data-command-dock={isMirrored ? "opponent" : "player"}
      >
        {fullContent(splitOverview, underPiles, railHome)}
      </div>
    );
  }

  return (
    <CompactCommandDock
      inactive={inactive}
      isMirrored={isMirrored}
      commanders={commandZoneLeadersForPlayer}
      conspiracies={conspiraciesForPlayer}
      bosses={bossesForPlayer}
      emblemCount={emblemCount}
      damageEntries={damageEntries}
      label={t("zone.commandZone")}
      dockRole={isMirrored ? "opponent" : "player"}
    >
      {fullContent(false)}
    </CompactCommandDock>
  );
}

interface CompactCommandDockProps {
  inactive?: boolean;
  isMirrored: boolean;
  dockRole: "player" | "opponent";
  commanders: GameObject[];
  conspiracies?: GameObject[];
  bosses?: GameObject[];
  emblemCount: number;
  damageEntries: CommanderDamageEntry[];
  label: string;
  children: React.ReactNode;
}

function CompactCommandDock({
  inactive = false,
  isMirrored,
  dockRole,
  commanders,
  conspiracies,
  bosses,
  emblemCount,
  damageEntries,
  label,
  children,
}: CompactCommandDockProps) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (inactive) setOpen(false);
  }, [inactive]);
  const anchorRef = useRef<HTMLDivElement | null>(null);
  useFocusFollowsDock(anchorRef);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const [popoverPos, setPopoverPos] = useState<{ left: number; top: number } | null>(null);
  const firstCard = commanders[0] ?? conspiracies?.[0] ?? bosses?.[0];
  // The closed dock has only one picture. Never phase a partner's picture in its place.
  useCommanderReturnTile(anchorRef, firstCard);
  const displayName = useLocalizedCardName(firstCard?.name ?? null) ?? firstCard?.name ?? "";
  const imageProps = firstCard ? objectImageProps(firstCard) : null;
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(
    imageProps?.cardName ?? "",
    {
      size: "normal",
      faceIndex: imageProps?.faceIndex,
      isToken: imageProps?.isToken,
      tokenFilters: imageProps?.tokenFilters,
      tokenImageRef: imageProps?.tokenImageRef,
      oracleId: imageProps?.oracleId,
      faceName: imageProps?.faceName,
      ownerPrinting: imageProps?.ownerPrinting,
    },
  );
  const totalDamage = damageEntries.reduce(
    (sum, entry) => sum + entry.views.reduce((s, v) => s + v.damage, 0),
    0,
  );
  const totalCards = commanders.length + (conspiracies?.length ?? 0) + (bosses?.length ?? 0);

  useEffect(() => {
    if (!open) return;

    function onPointerDown(event: PointerEvent) {
      const target = event.target;
      if (!(target instanceof Node)) return;
      // The press on a still copy is replayed on the live control.
      if (target instanceof Element && target.closest("[data-seat-hold]")) return;
      if (anchorRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      setOpen(false);
    }

    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [open]);

  useEffect(() => {
    if (!open) return;

    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") setOpen(false);
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  useEffect(() => {
    if (!open) return;

    function updatePosition() {
      const rect = anchorRef.current?.getBoundingClientRect();
      if (!rect) return;
      setPopoverPos({
        left: rect.right,
        top: isMirrored ? rect.bottom + 4 : rect.top - 4,
      });
    }

    updatePosition();
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [isMirrored, open]);

  useEffect(() => () => {
    if (closeTimerRef.current != null) window.clearTimeout(closeTimerRef.current);
  }, []);

  const openDock = () => {
    if (closeTimerRef.current != null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
    setOpen(true);
  };
  const scheduleCloseDock = () => {
    if (closeTimerRef.current != null) window.clearTimeout(closeTimerRef.current);
    closeTimerRef.current = window.setTimeout(() => {
      if (popoverRef.current?.querySelector("[data-command-card-carried]")) {
        scheduleCloseDock();
        return;
      }
      setOpen(false);
      closeTimerRef.current = null;
    }, 120);
  };

  return (
    <div
      ref={anchorRef}
      className="game-scaled-chrome relative overflow-visible"
      onMouseEnter={openDock}
      onMouseLeave={scheduleCloseDock}
      data-debug-label="Command"
      data-command-dock={dockRole}
    >
      <button
        type="button"
        onClick={openDock}
        className="relative flex h-12 w-12 items-center justify-center rounded-lg border border-amber-400/60 bg-stone-900 shadow-md transition-transform hover:scale-105"
        // A split seat zoomed to fit its cards (useFitSeatZoom) must not shrink this touch target below its size.
        style={KEEP_TAP_SIZE}
        title={label}
        aria-expanded={open}
      >
        <span key={firstCard?.id} className="relative block h-full w-full overflow-hidden rounded-lg" data-commander-return-place="">
          <span className="relative flex h-full w-full items-center justify-center" data-commander-return-art={firstCard && isLoading ? "loading" : ""}>
            {firstCard && isLoading ? (
              <span className="h-full w-full animate-pulse rounded-lg bg-gray-700" />
            ) : firstCard && src ? (
              <span className="relative flex h-full w-full items-center justify-center overflow-hidden rounded-lg bg-black/70">
                <CardFoilImage
                  ownerFace={ownerFace}
                  foilObjectId={firstCard?.id}
                  src={src}
                  {...getCardImageSrcSetProps(src, rungs)}
                  alt={displayName}
                  className="h-full w-full object-contain"
                  draggable={false}
                  onError={() => advanceFailedSource?.(src)}
                />
              </span>
            ) : firstCard ? (
              // The dock's zoom already scales this tile; the fallback must not zoom
              // its name a second time.
              <span className="contents [--screen-scale:1]">
                <CardArtFallback
                  name={displayName}
                  variant="artCrop"
                  className="h-full w-full rounded-lg"
                />
              </span>
            ) : (
              <span aria-hidden className="text-2xl leading-none text-amber-500/80">✦</span>
            )}
          </span>
        </span>
      </button>
      {totalCards > 1 && (
        <span className="pointer-events-none absolute left-0 top-0 rounded-br bg-amber-700 px-1 text-[9px] font-bold text-amber-100">
          ×{totalCards}
        </span>
      )}
      {emblemCount > 0 && (
        <span className="pointer-events-none absolute -bottom-1 -left-1 inline-flex h-4 min-w-4 items-center justify-center rounded-full border border-black/70 bg-amber-600 px-1 text-[9px] font-bold text-black shadow">
          ✦{emblemCount}
        </span>
      )}
      {totalDamage > 0 && (
        <span className="pointer-events-none absolute -bottom-1 -right-1 inline-flex h-4 min-w-4 items-center justify-center rounded-full border border-black/70 bg-red-700 px-1 text-[9px] font-bold text-red-100 shadow">
          {totalDamage}
        </span>
      )}
      {open && !inactive && popoverPos && createPortal(
        <div
          ref={popoverRef}
          data-command-panel={dockRole}
          className="fixed z-50 rounded-lg border border-white/15 bg-black/85 p-2 shadow-xl backdrop-blur-md"
          onMouseEnter={openDock}
          onMouseLeave={scheduleCloseDock}
          style={{
            ...dockStyle(POPOVER_SCALE),
            left: popoverPos.left,
            top: popoverPos.top,
            transform: isMirrored ? "translateX(-100%)" : "translate(-100%, -100%)",
          }}
        >
          {children}
        </div>,
        document.body,
      )}
    </div>
  );
}

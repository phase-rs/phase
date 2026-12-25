import { useEffect, useId, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import type { DraftCardInstance, DraftPlayerView } from "../../adapter/draft-adapter";
import { menuButtonClass } from "../menu/buttonStyles";
import type { CardHoverInfo } from "../card/CardPreview";
import { HoverCardPreview } from "../card/HoverCardPreview";
import { useDraftCardFace } from "./DraftCardFace";

interface DraftLogCardTileProps {
  card: DraftCardInstance | null;
  instanceId: string;
  picked: boolean;
  onHover: (info: CardHoverInfo | null) => void;
}

function DraftLogCardTile({ card, instanceId, picked, onHover }: DraftLogCardTileProps) {
  const { t } = useTranslation("draft");
  const cardName = card?.name ?? t("draftLog.unknownCard", { id: instanceId });
  const sourcePrinting = card && card.set_code && card.collector_number
    ? { setCode: card.set_code, collectorNumber: card.collector_number }
    : undefined;
  const { src, displayName } = useDraftCardFace(cardName, sourcePrinting, card?.printing);

  const handleEnter = () => {
    if (!card) return;
    onHover({
      name: card.name,
      sourcePrinting,
    });
  };

  return (
    <div
      data-draft-log-card={instanceId}
      data-draft-log-picked={picked ? "true" : "false"}
      onMouseEnter={handleEnter}
      onMouseLeave={() => onHover(null)}
      onFocus={handleEnter}
      onBlur={() => onHover(null)}
      tabIndex={0}
      className={`group relative overflow-hidden rounded-lg border transition-all ${
        picked
          ? "border-emerald-400/90 ring-2 ring-emerald-400/60 shadow-[0_0_20px_rgba(16,185,129,0.28)]"
          : "border-white/10 bg-white/[0.03] hover:border-white/25"
      }`}
    >
      <div className="relative aspect-[488/680] w-full bg-gray-900">
        {src ? (
          <img
            src={src}
            alt={displayName}
            loading="lazy"
            className={`h-full w-full object-cover ${picked ? "" : "opacity-85 group-hover:opacity-100"}`}
          />
        ) : (
          <div className="flex h-full w-full flex-col justify-between p-2 text-left">
            <span className="line-clamp-3 text-xs font-medium text-white/90">{displayName}</span>
            {card?.type_line && (
              <span className="line-clamp-2 text-[10px] text-white/50">{card.type_line}</span>
            )}
          </div>
        )}
        {picked && (
          <span className="absolute left-1.5 top-1.5 rounded bg-emerald-500/95 px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-gray-950 shadow">
            {t("draftLog.pickedBadge")}
          </span>
        )}
      </div>
      <div className="truncate border-t border-white/10 bg-gray-950/90 px-2 py-1 text-[11px] text-white/85">
        {displayName}
      </div>
    </div>
  );
}

export interface DraftLogModalProps {
  view: DraftPlayerView;
  onClose: () => void;
}

export function DraftLogModal({ view, onClose }: DraftLogModalProps) {
  const { t } = useTranslation("draft");
  const titleId = useId();
  const draftLog = view.draft_log ?? null;
  const seatLogs = useMemo(() => draftLog?.seats ?? [], [draftLog]);
  const [selectedSeatIndex, setSelectedSeatIndex] = useState<number>(
    () => seatLogs[0]?.seat_index ?? 0,
  );
  const [stepIndex, setStepIndex] = useState(0);
  const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);

  const activeSeatLog = useMemo(
    () => seatLogs.find((s) => s.seat_index === selectedSeatIndex) ?? seatLogs[0] ?? null,
    [seatLogs, selectedSeatIndex],
  );
  const picks = useMemo(() => activeSeatLog?.picks ?? [], [activeSeatLog]);
  const clampedStep = picks.length > 0 ? Math.min(stepIndex, picks.length - 1) : 0;
  const activePick = picks[clampedStep] ?? null;

  const packNumbers = useMemo(() => {
    const seen = new Set<number>();
    const list: number[] = [];
    for (const entry of picks) {
      if (!seen.has(entry.pack_number)) {
        seen.add(entry.pack_number);
        list.push(entry.pack_number);
      }
    }
    return list;
  }, [picks]);

  const picksInActivePack = useMemo(() => {
    if (!activePick) return [];
    return picks
      .map((entry, idx) => ({ entry, idx }))
      .filter(({ entry }) => entry.pack_number === activePick.pack_number);
  }, [picks, activePick]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
        return;
      }
      const target = event.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)) {
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        setStepIndex((cur) => (picks.length > 0 ? Math.max(0, Math.min(cur, picks.length - 1) - 1) : 0));
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        setStepIndex((cur) => (picks.length > 0 ? Math.min(picks.length - 1, cur + 1) : 0));
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, picks.length]);

  const seatDisplayName = (seatIdx: number): { name: string; isBot: boolean } => {
    const seat = view.seats.find((s) => s.seat_index === seatIdx);
    return {
      name: seat?.display_name || t("draftLog.seatFallback", { index: seatIdx + 1 }),
      isBot: seat?.is_bot ?? false,
    };
  };

  const pickedSet = useMemo(
    () => new Set(activePick?.picked_instance_ids ?? []),
    [activePick],
  );

  const pickedCardNames = useMemo(() => {
    if (!activePick || !draftLog) return "";
    return activePick.picked_instance_ids
      .map((id) => draftLog.cards[id]?.name ?? t("draftLog.unknownCard", { id }))
      .join(", ");
  }, [activePick, draftLog, t]);

  const otherSeatsHidden = seatLogs.length === 1 && view.seats.length > 1;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-3 sm:p-6"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <HoverCardPreview
        card={hoveredCard}
        hoverDelayMs={0}
        mobileLayout="compact"
        onDismiss={() => setHoveredCard(null)}
      />
      <div className="flex max-h-[92vh] w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-white/15 bg-gray-950 shadow-2xl">
        {/* Header */}
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/10 px-4 py-3 sm:px-6">
          <div className="flex flex-wrap items-center gap-3">
            <h2 id={titleId} className="menu-display text-xl text-white">
              {t("draftLog.title")}
            </h2>
            {otherSeatsHidden && (
              <span className="rounded-full border border-white/15 bg-white/5 px-2.5 py-0.5 text-xs text-white/65">
                {t("draftLog.otherSeatsHidden")}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            className={menuButtonClass({ tone: "neutral", size: "sm" })}
          >
            {t("draftLog.close")}
          </button>
        </div>

        {/* Seat switcher (when multiple seats are visible) */}
        {seatLogs.length > 1 && (
          <div
            role="tablist"
            aria-label={t("draftLog.seatLabel")}
            className="flex flex-wrap items-center gap-1.5 border-b border-white/10 bg-white/[0.02] px-4 py-2.5 sm:px-6"
          >
            {seatLogs.map((seatLog) => {
              const info = seatDisplayName(seatLog.seat_index);
              const selected = activeSeatLog?.seat_index === seatLog.seat_index;
              return (
                <button
                  key={seatLog.seat_index}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => {
                    setSelectedSeatIndex(seatLog.seat_index);
                    setStepIndex(0);
                  }}
                  className={`flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-medium transition-colors ${
                    selected
                      ? "border-emerald-400/70 bg-emerald-500/20 text-emerald-100"
                      : "border-white/10 bg-white/5 text-white/70 hover:border-white/25 hover:text-white"
                  }`}
                >
                  <span>{info.name}</span>
                  {info.isBot && (
                    <span className="rounded bg-white/10 px-1 py-0.5 text-[10px] text-white/60">
                      {t("draftLog.botBadge")}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        )}

        {activePick && draftLog ? (
          <>
            {/* Pack & pick navigation */}
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/10 px-4 py-3 sm:px-6">
              <div className="flex flex-wrap items-center gap-2">
                {packNumbers.map((packNum) => {
                  const active = activePick.pack_number === packNum;
                  return (
                    <button
                      key={packNum}
                      type="button"
                      onClick={() => {
                        const firstInPack = picks.findIndex((p) => p.pack_number === packNum);
                        if (firstInPack >= 0) setStepIndex(firstInPack);
                      }}
                      className={`rounded-md border px-2.5 py-1 text-xs font-medium transition-colors ${
                        active
                          ? "border-cyan-400/70 bg-cyan-500/20 text-cyan-100"
                          : "border-white/10 bg-white/5 text-white/65 hover:border-white/25 hover:text-white"
                      }`}
                    >
                      {t("draftLog.packTab", { pack: packNum + 1 })}
                    </button>
                  );
                })}
              </div>

              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setStepIndex((cur) => Math.max(0, cur - 1))}
                  disabled={clampedStep <= 0}
                  className={menuButtonClass({
                    tone: "neutral",
                    size: "xs",
                    disabled: clampedStep <= 0,
                  })}
                >
                  {t("draftLog.previousPick")}
                </button>
                <span className="min-w-[8.5rem] text-center text-xs font-medium text-white/85">
                  {t("draftLog.packPickHeading", {
                    pack: activePick.pack_number + 1,
                    pick: activePick.pick_number + 1,
                  })}
                </span>
                <button
                  type="button"
                  onClick={() => setStepIndex((cur) => Math.min(picks.length - 1, cur + 1))}
                  disabled={clampedStep >= picks.length - 1}
                  className={menuButtonClass({
                    tone: "neutral",
                    size: "xs",
                    disabled: clampedStep >= picks.length - 1,
                  })}
                >
                  {t("draftLog.nextPick")}
                </button>
              </div>
            </div>

            {/* Pick timeline pills for active pack */}
            <div className="flex flex-wrap items-center gap-1 border-b border-white/10 bg-white/[0.015] px-4 py-2 sm:px-6">
              {picksInActivePack.map(({ entry, idx }) => {
                const active = idx === clampedStep;
                return (
                  <button
                    key={`${entry.pack_number}-${entry.pick_number}-${idx}`}
                    type="button"
                    onClick={() => setStepIndex(idx)}
                    aria-current={active ? "step" : undefined}
                    className={`rounded px-2 py-0.5 text-[11px] font-medium transition-colors ${
                      active
                        ? "bg-emerald-500/90 text-gray-950"
                        : "bg-white/5 text-white/65 hover:bg-white/15 hover:text-white"
                    }`}
                  >
                    {t("draftLog.pickPill", {
                      pack: entry.pack_number + 1,
                      pick: entry.pick_number + 1,
                    })}
                  </button>
                );
              })}
              <span className="ml-auto text-[11px] text-white/45">
                {t("draftLog.stepProgress", { current: clampedStep + 1, total: picks.length })}
              </span>
            </div>

            {/* Pick summary + card grid */}
            <div className="flex-1 overflow-y-auto px-4 py-4 sm:px-6">
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2 text-sm">
                <p className="font-medium text-emerald-300">
                  {t("draftLog.pickedSummary", { cards: pickedCardNames })}
                </p>
                <span className="text-xs text-white/50">
                  {t("draftLog.packCardsCount", { count: activePick.pack_instance_ids.length })}
                </span>
              </div>

              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
                {activePick.pack_instance_ids.map((instanceId) => (
                  <DraftLogCardTile
                    key={instanceId}
                    card={draftLog.cards[instanceId] ?? null}
                    instanceId={instanceId}
                    picked={pickedSet.has(instanceId)}
                    onHover={setHoveredCard}
                  />
                ))}
              </div>
            </div>

            <div className="border-t border-white/10 px-4 py-2 text-center text-[11px] text-white/40 sm:px-6">
              {t("draftLog.keyboardHint")}
            </div>
          </>
        ) : (
          <div className="px-6 py-12 text-center text-sm text-white/60">
            {t("draftLog.empty")}
          </div>
        )}
      </div>
    </div>
  );
}

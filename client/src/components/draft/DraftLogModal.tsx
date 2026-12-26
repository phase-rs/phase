import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import { useTranslation } from "react-i18next";

import type { DraftCardInstance, DraftPlayerView } from "../../adapter/draft-adapter";
import { useLongPress } from "../../hooks/useLongPress";
import { copyText } from "../../services/copyText";
import { formatDraftPickLog } from "../../services/draftPickLogExport";
import { downloadBlob } from "../../services/fileDownload";
import { menuButtonClass } from "../menu/buttonStyles";
import type { CardHoverInfo } from "../card/CardPreview";
import { HoverCardPreview } from "../card/HoverCardPreview";
import { mouseHoverPreview } from "../deck-builder/hoverPreview";
import { FocusScope } from "../ui/FocusScope";
import type { FocusTarget } from "../ui/focusTarget";
import { useDraftCardFace } from "./DraftCardFace";

const TOUCH_MOVE_THRESHOLD_PX = 10;

function lookupDraftLogCard(
  cards: Record<string, DraftCardInstance>,
  instanceId: string,
): DraftCardInstance | null {
  return Object.hasOwn(cards, instanceId) ? (cards[instanceId] ?? null) : null;
}

interface ActiveCardPreview {
  info: CardHoverInfo;
  instanceId: string;
  source: "mouse" | "focus" | "touch";
}

interface DraftLogCardTileProps {
  card: DraftCardInstance | null;
  instanceId: string;
  picked: boolean;
  onMouseHover: (info: CardHoverInfo | null) => void;
  onFocusInspect: (info: CardHoverInfo | null) => void;
  onTouchInspect: (info: CardHoverInfo) => void;
  wasDismissedByEvent: (nativeEvent: Event) => boolean;
}

function DraftLogCardTile({
  card,
  instanceId,
  picked,
  onMouseHover,
  onFocusInspect,
  onTouchInspect,
  wasDismissedByEvent,
}: DraftLogCardTileProps) {
  const { t } = useTranslation("draft");
  const cardName = card?.name ?? t("draftLog.unknownCard", { id: instanceId });
  const sourcePrinting = useMemo(
    () => (card && card.set_code && card.collector_number
      ? { setCode: card.set_code, collectorNumber: card.collector_number }
      : undefined),
    [card],
  );
  const { src, displayName } = useDraftCardFace(cardName, sourcePrinting, card?.printing);

  const hoverInfo: CardHoverInfo | null = useMemo(
    () => (card ? { name: card.name, sourcePrinting } : null),
    [card, sourcePrinting],
  );
  const hoverProps = hoverInfo ? mouseHoverPreview(onMouseHover, hoverInfo) : null;
  const touchPressRef = useRef<{ pointerId: number; x: number; y: number; moved: boolean } | null>(null);
  const handleLongPress = useCallback(() => {
    if (hoverInfo) onTouchInspect(hoverInfo);
  }, [hoverInfo, onTouchInspect]);
  const longPress = useLongPress(handleLongPress);

  const handlePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== "touch" || !event.isPrimary || event.button !== 0 || !hoverInfo) {
      return;
    }
    if (wasDismissedByEvent(event.nativeEvent)) {
      touchPressRef.current = null;
      return;
    }
    touchPressRef.current = {
      pointerId: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      moved: false,
    };
    longPress.handlers.onPointerDown(event);
  };

  const handlePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== "touch") return;
    const press = touchPressRef.current;
    if (press !== null && press.pointerId === event.pointerId && !press.moved) {
      const dx = event.clientX - press.x;
      const dy = event.clientY - press.y;
      if (dx * dx + dy * dy > TOUCH_MOVE_THRESHOLD_PX * TOUCH_MOVE_THRESHOLD_PX) {
        press.moved = true;
      }
    }
    longPress.handlers.onPointerMove(event);
  };

  const handlePointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== "touch") return;
    const longPressFired = longPress.firedRef.current;
    longPress.handlers.onPointerUp(event);
    const press = touchPressRef.current;
    touchPressRef.current = null;
    if (
      hoverInfo
      && !longPressFired
      && press !== null
      && press.pointerId === event.pointerId
      && !press.moved
    ) {
      onTouchInspect(hoverInfo);
    }
  };

  const handlePointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== "touch") return;
    touchPressRef.current = null;
    longPress.handlers.onPointerCancel(event);
  };

  const handlePointerLeave = (event: ReactPointerEvent<HTMLDivElement>) => {
    longPress.handlers.onPointerLeave(event);
    hoverProps?.onPointerLeave(event);
  };

  return (
    <div
      data-draft-log-card={instanceId}
      data-draft-log-picked={picked ? "true" : "false"}
      {...(hoverProps ?? {})}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      onPointerCancel={handlePointerCancel}
      onPointerLeave={handlePointerLeave}
      onContextMenu={longPress.handlers.onContextMenu}
      onFocus={() => {
        if (hoverInfo) onFocusInspect(hoverInfo);
      }}
      onBlur={() => onFocusInspect(null)}
      tabIndex={0}
      className={`group relative select-none overflow-hidden rounded-lg border transition-all ${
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
  /** Opening control to restore keyboard focus to when the modal closes. */
  returnFocusRef?: RefObject<FocusTarget | null>;
}

export function DraftLogModal({ view, onClose, returnFocusRef }: DraftLogModalProps) {
  const { t } = useTranslation("draft");
  const titleId = useId();
  const overlayRef = useRef<HTMLDivElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);

  const draftLog = view.draft_log ?? null;
  const seatLogs = useMemo(() => draftLog?.seats ?? [], [draftLog]);
  const [selectedSeatIndex, setSelectedSeatIndex] = useState<number>(
    () => seatLogs[0]?.seat_index ?? 0,
  );
  const [selectedPackIdx, setSelectedPackIdx] = useState(0);
  const [selectedPickIdx, setSelectedPickIdx] = useState(0);
  const [activePreview, setActivePreview] = useState<ActiveCardPreview | null>(null);
  const dismissedTouchRef = useRef<{ event: Event; instanceId: string } | null>(null);

  // The text last copied, so the label resets once another seat's log is shown.
  const [copiedText, setCopiedText] = useState<string | null>(null);

  const dismissPreview = useCallback(() => {
    setActivePreview(null);
  }, []);

  useEffect(() => {
    if (activePreview?.source !== "touch" || typeof document === "undefined") {
      return undefined;
    }
    const openInstanceId = activePreview.instanceId;
    const handlePointerDown = (event: PointerEvent) => {
      dismissedTouchRef.current = { event, instanceId: openInstanceId };
      setActivePreview(null);
    };
    const handleScrollOrWheel = () => {
      setActivePreview(null);
    };
    document.addEventListener("pointerdown", handlePointerDown, true);
    document.addEventListener("scroll", handleScrollOrWheel, true);
    document.addEventListener("wheel", handleScrollOrWheel, true);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown, true);
      document.removeEventListener("scroll", handleScrollOrWheel, true);
      document.removeEventListener("wheel", handleScrollOrWheel, true);
    };
  }, [activePreview]);

  const activeSeatLog = useMemo(
    () => seatLogs.find((s) => s.seat_index === selectedSeatIndex) ?? seatLogs[0] ?? null,
    [seatLogs, selectedSeatIndex],
  );
  const packs = useMemo(() => activeSeatLog?.packs ?? [], [activeSeatLog]);
  // The export is the log on screen: the selected seat, as far as it is visible.
  const exportText = useMemo(
    () => (draftLog && activeSeatLog ? formatDraftPickLog(activeSeatLog, draftLog.cards) : ""),
    [draftLog, activeSeatLog],
  );
  const handleCopy = async () => {
    setCopiedText((await copyText(exportText)) ? exportText : null);
  };
  const handleSave = () => {
    // A cancelled save dialog rejects; there is nothing to report.
    downloadBlob("draft-log.txt", new Blob([exportText], { type: "text/plain" }))
      .catch(() => undefined);
  };
  const clampedPackIdx = packs.length > 0 ? Math.min(selectedPackIdx, packs.length - 1) : 0;
  const activePack = packs[clampedPackIdx] ?? null;
  const picksInActivePack = activePack?.picks ?? [];
  const clampedPickIdx = picksInActivePack.length > 0
    ? Math.min(selectedPickIdx, picksInActivePack.length - 1)
    : 0;
  const activePick = picksInActivePack[clampedPickIdx] ?? null;

  const totalPicks = useMemo(
    () => packs.reduce((sum, group) => sum + group.picks.length, 0),
    [packs],
  );
  const currentStepNumber = useMemo(() => {
    let offset = 0;
    for (let i = 0; i < clampedPackIdx; i++) {
      offset += packs[i]?.picks.length ?? 0;
    }
    return offset + clampedPickIdx + 1;
  }, [packs, clampedPackIdx, clampedPickIdx]);

  const canStepPrev = clampedPackIdx > 0 || clampedPickIdx > 0;
  const canStepNext =
    (activePack !== null && clampedPickIdx + 1 < activePack.picks.length)
    || clampedPackIdx + 1 < packs.length;

  const stepPrev = () => {
    setActivePreview(null);
    if (clampedPickIdx > 0) {
      setSelectedPickIdx(clampedPickIdx - 1);
      return;
    }
    for (let p = clampedPackIdx - 1; p >= 0; p--) {
      const len = packs[p]?.picks.length ?? 0;
      if (len > 0) {
        setSelectedPackIdx(p);
        setSelectedPickIdx(len - 1);
        return;
      }
    }
  };

  const stepNext = () => {
    setActivePreview(null);
    if (activePack && clampedPickIdx + 1 < activePack.picks.length) {
      setSelectedPickIdx(clampedPickIdx + 1);
      return;
    }
    for (let p = clampedPackIdx + 1; p < packs.length; p++) {
      if ((packs[p]?.picks.length ?? 0) > 0) {
        setSelectedPackIdx(p);
        setSelectedPickIdx(0);
        return;
      }
    }
  };

  const seatDisplayName = (seatIdx: number): { name: string; isBot: boolean } => {
    const seat = view.seats.find((s) => s.seat_index === seatIdx);
    return {
      name: seat?.display_name || t("draftLog.seatFallback", { index: seatIdx + 1 }),
      isBot: seat?.is_bot ?? false,
    };
  };

  const pickedCardNames = useMemo(() => {
    if (!activePick || !draftLog) return "";
    return activePick.picked_instance_ids
      .map((id) => lookupDraftLogCard(draftLog.cards, id)?.name ?? t("draftLog.unknownCard", { id }))
      .join(", ");
  }, [activePick, draftLog, t]);

  const visibilityNotice = draftLog?.visibility === "OwnSeatUntilComplete"
    ? t("draftLog.otherSeatsHidden")
    : draftLog?.visibility === "OwnSeatOnly"
      ? t("draftLog.otherSeatsHiddenOutsideDraft")
      : null;

  return (
    <FocusScope
      active
      containerRef={dialogRef}
      ownerRef={overlayRef}
      initialFocusRef={closeButtonRef}
      returnFocusRef={returnFocusRef}
      onEscape={onClose}
    >
      {({ onKeyDown: scopeOnKeyDown }) => {
        const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
          scopeOnKeyDown(event);
          if (event.defaultPrevented) return;
          const target = event.target as HTMLElement | null;
          if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)) {
            return;
          }
          if (event.key === "ArrowLeft") {
            event.preventDefault();
            stepPrev();
          } else if (event.key === "ArrowRight") {
            event.preventDefault();
            stepNext();
          }
        };

        return (
          <div
            ref={overlayRef}
            onKeyDown={handleKeyDown}
            className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-3 sm:p-6"
            onClick={(event) => {
              if (event.target === event.currentTarget) onClose();
            }}
          >
            <HoverCardPreview
              card={activePreview?.info ?? null}
              hoverDelayMs={0}
              mobileLayout="compact"
              onDismiss={dismissPreview}
              // Touch tap and keyboard focus are explicit inspections: keep the
              // preview visible in "shift" hover mode without Shift held. Mouse
              // hover still requires Shift (sticky=false).
              sticky={activePreview?.source === "touch" || activePreview?.source === "focus"}
            />
            <div
              ref={dialogRef}
              role="dialog"
              aria-modal="true"
              aria-labelledby={titleId}
              tabIndex={-1}
              className="flex max-h-[92vh] w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-white/15 bg-gray-950 shadow-2xl focus:outline-none"
            >
              {/* Header */}
              <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/10 px-4 py-3 sm:px-6">
                <div className="flex flex-wrap items-center gap-3">
                  <h2 id={titleId} className="menu-display text-xl text-white">
                    {t("draftLog.title")}
                  </h2>
                  {visibilityNotice && (
                    <span className="rounded-full border border-white/15 bg-white/5 px-2.5 py-0.5 text-xs text-white/65">
                      {visibilityNotice}
                    </span>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {exportText !== "" && (
                    <>
                      <button
                        type="button"
                        onClick={() => { void handleCopy(); }}
                        className={menuButtonClass({ tone: "neutral", size: "sm" })}
                      >
                        {copiedText === exportText ? t("draftLog.copied") : t("draftLog.copyLog")}
                      </button>
                      <button
                        type="button"
                        onClick={handleSave}
                        className={menuButtonClass({ tone: "neutral", size: "sm" })}
                      >
                        {t("draftLog.saveLog")}
                      </button>
                    </>
                  )}
                  <button
                    ref={closeButtonRef}
                    type="button"
                    onClick={onClose}
                    className={menuButtonClass({ tone: "neutral", size: "sm" })}
                  >
                    {t("draftLog.close")}
                  </button>
                </div>
              </div>

              {/* Seat switcher (when multiple seats are visible) */}
              {seatLogs.length > 1 && (
                <div
                  role="tablist"
                  aria-label={t("draftLog.seatLabel")}
                  className="flex flex-wrap items-center gap-1.5 border-b border-white/10 bg-white/[0.02] px-4 py-2.5 sm:px-6"
                >
                  {seatLogs.map((seatLog) => {
                    const { name, isBot } = seatDisplayName(seatLog.seat_index);
                    const active = activeSeatLog?.seat_index === seatLog.seat_index;
                    return (
                      <button
                        key={seatLog.seat_index}
                        type="button"
                        role="tab"
                        aria-selected={active}
                        onClick={() => {
                          setActivePreview(null);
                          setSelectedSeatIndex(seatLog.seat_index);
                          setSelectedPackIdx(0);
                          setSelectedPickIdx(0);
                        }}
                        className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                          active
                            ? "border-emerald-400/70 bg-emerald-500/20 text-emerald-100"
                            : "border-white/10 bg-white/[0.03] text-white/70 hover:border-white/25 hover:text-white"
                        }`}
                      >
                        <span>{name}</span>
                        {isBot && (
                          <span className="rounded bg-white/10 px-1 py-0.2 text-[10px] text-white/60">
                            {t("draftLog.botBadge")}
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              )}

              {draftLog && activePick && activePack ? (
                <>
                  {/* Pack selector + step navigation */}
                  <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/10 px-4 py-2.5 sm:px-6">
                    <div className="flex flex-wrap items-center gap-1.5">
                      {packs.map((packGroup, packIdx) => {
                        const active = packIdx === clampedPackIdx;
                        return (
                          <button
                            key={packGroup.pack_number}
                            type="button"
                            onClick={() => {
                              setActivePreview(null);
                              setSelectedPackIdx(packIdx);
                              setSelectedPickIdx(0);
                            }}
                            aria-pressed={active}
                            className={`rounded-md border px-2.5 py-1 text-xs font-medium transition-colors ${
                              active
                                ? "border-sky-400/70 bg-sky-500/20 text-sky-100"
                                : "border-white/10 bg-white/[0.03] text-white/70 hover:border-white/25 hover:text-white"
                            }`}
                          >
                            {t("draftLog.packTab", { pack: packGroup.pack_number + 1 })}
                          </button>
                        );
                      })}
                    </div>

                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={stepPrev}
                        disabled={!canStepPrev}
                        className={menuButtonClass({
                          tone: "neutral",
                          size: "xs",
                          disabled: !canStepPrev,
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
                        onClick={stepNext}
                        disabled={!canStepNext}
                        className={menuButtonClass({
                          tone: "neutral",
                          size: "xs",
                          disabled: !canStepNext,
                        })}
                      >
                        {t("draftLog.nextPick")}
                      </button>
                    </div>
                  </div>

                  {/* Pick timeline pills for active pack */}
                  <div className="flex flex-wrap items-center gap-1 border-b border-white/10 bg-white/[0.015] px-4 py-2 sm:px-6">
                    {picksInActivePack.map((entry, idx) => {
                      const active = idx === clampedPickIdx;
                      return (
                        <button
                          key={`${entry.pack_number}-${entry.pick_number}-${idx}`}
                          type="button"
                          onClick={() => {
                            setActivePreview(null);
                            setSelectedPickIdx(idx);
                          }}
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
                      {t("draftLog.stepProgress", { current: currentStepNumber, total: totalPicks })}
                    </span>
                  </div>

                  {/* Pick summary + card grid */}
                  <div className="flex-1 overflow-y-auto px-4 py-4 sm:px-6">
                    <div className="mb-3 flex flex-wrap items-center justify-between gap-2 text-sm">
                      <p className="font-medium text-emerald-300">
                        {t("draftLog.pickedSummary", { cards: pickedCardNames })}
                      </p>
                      <span className="text-xs text-white/50">
                        {t("draftLog.packCardsCount", { count: activePick.pack_cards.length })}
                      </span>
                    </div>

                    <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
                      {activePick.pack_cards.map(({ instance_id, picked }) => (
                        <DraftLogCardTile
                          key={instance_id}
                          card={lookupDraftLogCard(draftLog.cards, instance_id)}
                          instanceId={instance_id}
                          picked={picked}
                          onMouseHover={(info) =>
                            setActivePreview(info ? { info, instanceId: instance_id, source: "mouse" } : null)
                          }
                          onFocusInspect={(info) => {
                            setActivePreview((current) => {
                              if (!info) return null;
                              if (current?.source === "touch" && current.instanceId === instance_id) {
                                return current;
                              }
                              return { info, instanceId: instance_id, source: "focus" };
                            });
                          }}
                          onTouchInspect={(info) =>
                            setActivePreview({ info, instanceId: instance_id, source: "touch" })
                          }
                          wasDismissedByEvent={(nativeEvent) =>
                            dismissedTouchRef.current?.event === nativeEvent
                            && dismissedTouchRef.current.instanceId === instance_id
                          }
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
      }}
    </FocusScope>
  );
}

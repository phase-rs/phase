import { useCallback, useEffect, useMemo, useState } from "react";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { DraftCardInstance, DraftPoolGroup, DraftPlayerView } from "../../adapter/draft-adapter";
import { useLongPress } from "../../hooks/useLongPress";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay";
import type { CardHoverInfo } from "../card/CardPreview";
import { HoverCardPreview } from "../card/HoverCardPreview";
import { mouseHoverPreview } from "../deck-builder/hoverPreview";
import { CardSupportBadge } from "./CardSupportBadge";
import { draftCardHoverInfo, useDraftCardFace } from "./DraftCardFace";
import { menuButtonClass } from "../menu/buttonStyles";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { POOL_GROUP_LABEL_KEYS } from "./poolGroupLabels";

interface SealedPackOpeningProps {
  view: DraftPlayerView;
  onComplete: () => void;
}

/** The pull whose zoom is open, so only that pull can replace it. */
interface HoveredPull {
  instanceId: string;
  info: CardHoverInfo;
}

interface PullHover {
  /** The pull whose zoom is open. */
  openId: string | null;
  show: (pull: HoveredPull | null) => void;
  /** Replaces the zoom only while it is this pull's. */
  refresh: (pull: HoveredPull) => void;
}

/** Callout styling for the rarities a Limited player scans a pull for. */
const RARITY_CALLOUTS = {
  rare: {
    ring: "ring-2 ring-amber-300/90 shadow-[0_0_14px_rgba(252,211,77,0.35)]",
    badge: "bg-amber-300 text-amber-950",
  },
  mythic: {
    ring: "ring-2 ring-orange-500 shadow-[0_0_16px_rgba(249,115,22,0.5)]",
    badge: "bg-orange-500 text-orange-950",
  },
} as const;

function calloutRarity(rarity: string): keyof typeof RARITY_CALLOUTS | null {
  return rarity === "rare" || rarity === "mythic" ? rarity : null;
}

function PullCard({ card, index, delay, hover }: {
  card: DraftCardInstance;
  index: number;
  delay?: number;
  hover: PullHover;
}) {
  const { t } = useTranslation("draft");
  const {
    src, isLoading, rungs, advanceFailedSource, ownerFace, displayName, hasAlternateFace, toggleFace,
    otherFaceName,
  } = useDraftCardFace(
    card.name,
    { setCode: card.set_code, collectorNumber: card.collector_number },
    card.printing,
  );
  const reduceMotion = useReducedMotion();
  const resolvedDelay = delay ?? index * 0.045;
  // The pull owns the side shown: its own button and the zoom's both turn it here.
  const pull = useMemo<HoveredPull>(() => ({
    instanceId: card.instance_id,
    info: {
      ...draftCardHoverInfo(card, otherFaceName),
      ...(hasAlternateFace && { onSwitchFace: toggleFace }),
    },
  }), [card, otherFaceName, hasAlternateFace, toggleFace]);
  const longPress = useLongPress(() => hover.show(pull));
  const mouseHover = mouseHoverPreview(
    (info) => hover.show(info && { instanceId: card.instance_id, info }),
    pull.info,
  );
  const { refresh } = hover;
  useEffect(() => refresh(pull), [pull, refresh]);
  const rarity = calloutRarity(card.rarity);

  return (
    <motion.div
      initial={reduceMotion ? false : { opacity: 0, y: 26, rotate: index % 2 ? 2 : -2 }}
      animate={{ opacity: 1, y: 0, rotate: 0 }}
      transition={{ delay: reduceMotion ? 0 : resolvedDelay, type: "spring", stiffness: 230, damping: 22 }}
      className={`relative select-none overflow-hidden rounded-[14px] ${rarity ? RARITY_CALLOUTS[rarity].ring : "ring-1 ring-white/10"}`}
      {...mouseHover}
      {...longPress.handlers}
      onPointerLeave={(event) => {
        longPress.handlers.onPointerLeave?.(event);
        mouseHover.onPointerLeave(event);
      }}
    >
      {isLoading || !src ? (
        <div className="flex aspect-[488/680] animate-pulse items-center justify-center bg-white/5 px-2 text-center text-xs text-white/40">
          {displayName}
        </div>
      ) : (
        <CardFoilImage
          key={src}
          ownerFace={ownerFace}
          src={src}
          {...getCardImageSrcSetProps(src, rungs)}
          alt={displayName}
          draggable={false}
          onError={() => advanceFailedSource?.(src)}
          className="aspect-[488/680] w-full object-cover"
        />
      )}
      <CardSupportBadge cardName={card.name} />
      <div className="absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/80 to-transparent px-2 pb-1.5 pt-5">
        <div className="flex items-end justify-between gap-1">
          <span className="line-clamp-1 text-[10px] leading-tight text-white/85">{displayName}</span>
          {rarity && (
            <span className={`shrink-0 rounded px-1 text-[9px] font-bold uppercase leading-tight ${RARITY_CALLOUTS[rarity].badge}`}>
              {t(POOL_GROUP_LABEL_KEYS[rarity])}
            </span>
          )}
        </div>
      </div>
      {hasAlternateFace && (
        <button
          type="button"
          aria-label={t("sealedOpening.flipCard", { card: card.name })}
          // Flips an open zoom of this pull too, so the press must not close it.
          data-keeps-card-preview={hover.openId === card.instance_id ? "" : undefined}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={toggleFace}
          className="absolute right-1 top-8 flex h-7 w-7 items-center justify-center rounded-full bg-black/75 text-sm text-white ring-1 ring-white/20 hover:bg-black"
        >
          ↺
        </button>
      )}
    </motion.div>
  );
}

function PackBack({ onOpen, packNumber, packCount }: {
  onOpen: () => void;
  packNumber: number;
  packCount: number;
}) {
  const { t } = useTranslation("draft");
  const reduceMotion = useReducedMotion();

  return (
    <motion.div
      initial={reduceMotion ? false : { opacity: 0, scale: 0.9, y: 20 }}
      animate={{ opacity: 1, scale: 1, y: 0 }}
      exit={{ opacity: 0, scale: 1.08, rotate: 4 }}
      transition={{ type: "spring", stiffness: 220, damping: 20 }}
      className="flex flex-col items-center gap-7 py-8"
    >
      <p className="text-sm font-medium uppercase tracking-[0.18em] text-white/50">
        {t("sealedOpening.packProgress", { current: packNumber, total: packCount })}
      </p>
      <motion.button
        type="button"
        aria-label={t("sealedOpening.openPackArt")}
        onClick={onOpen}
        whileHover={reduceMotion ? undefined : { y: -5, rotate: -1 }}
        whileTap={{ scale: 0.97 }}
        className="relative flex aspect-[5/7] w-52 items-center justify-center overflow-hidden rounded-[18px] border border-amber-200/35 bg-[radial-gradient(circle_at_35%_22%,rgba(254,243,199,0.45),transparent_25%),linear-gradient(145deg,#713f12,#b45309_45%,#451a03)] shadow-[0_24px_50px_rgba(0,0,0,0.45),inset_0_1px_0_rgba(255,255,255,0.4)] focus-visible:ring-[3px] focus-visible:ring-amber-200/50"
      >
        <span className="absolute inset-3 rounded-[12px] border border-amber-100/25" />
        <span className="absolute inset-x-0 top-1/2 h-px bg-amber-100/30" />
        <span className="relative flex h-20 w-20 items-center justify-center rounded-full border border-amber-100/45 bg-amber-950/35 text-3xl text-amber-100 shadow-[inset_0_1px_10px_rgba(0,0,0,0.45)]">
          ✦
        </span>
      </motion.button>
      <button
        type="button"
        onClick={onOpen}
        className={menuButtonClass({ tone: "emerald", size: "lg" })}
      >
        {t("sealedOpening.openPack")}
      </button>
    </motion.div>
  );
}

function OpenedPack({ cards, packNumber, packCount, onNext, hover }: {
  cards: DraftCardInstance[];
  packNumber: number;
  packCount: number;
  onNext: () => void;
  hover: PullHover;
}) {
  const { t } = useTranslation("draft");

  return (
    <motion.div
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      className="flex flex-col gap-5"
    >
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <p className="text-sm font-medium uppercase tracking-[0.18em] text-white/50">
            {t("sealedOpening.packProgress", { current: packNumber, total: packCount })}
          </p>
          <h2 className="mt-1 menu-display text-2xl text-white">{t("sealedOpening.pulls")}</h2>
        </div>
        <span className="text-sm text-white/45">{t("pack.cardsInPack", { count: cards.length })}</span>
      </div>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 xl:grid-cols-7">
        {cards.map((card, index) => (
          <PullCard key={card.instance_id} card={card} index={index} hover={hover} />
        ))}
      </div>
      <div className="flex justify-center pt-2">
        <button type="button" onClick={onNext} className={menuButtonClass({ tone: "emerald", size: "lg" })}>
          {packNumber === packCount ? t("sealedOpening.viewPool") : t("sealedOpening.nextPack")}
        </button>
      </div>
    </motion.div>
  );
}

function OpenedAllPacks({ packs, startPackNumber, packCount, hover }: {
  packs: DraftCardInstance[][];
  startPackNumber: number;
  packCount: number;
  hover: PullHover;
}) {
  const { t } = useTranslation("draft");
  let cardIndex = 0;

  return (
    <motion.div
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      className="flex flex-col gap-8"
    >
      <div className="text-center">
        <h2 className="menu-display text-2xl text-white">{t("sealedOpening.pulls")}</h2>
      </div>
      {packs.map((cards, packOffset) => {
        const packNumber = startPackNumber + packOffset;
        return (
          <section key={packNumber} className="flex flex-col gap-3">
            <div className="flex flex-wrap items-end justify-between gap-3">
              <p className="text-sm font-medium uppercase tracking-[0.18em] text-white/50">
                {t("sealedOpening.packProgress", { current: packNumber, total: packCount })}
              </p>
              <span className="text-sm text-white/45">{t("pack.cardsInPack", { count: cards.length })}</span>
            </div>
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 xl:grid-cols-7">
              {cards.map((card) => {
                const delay = packOffset * 0.12 + (cardIndex % cards.length) * 0.02;
                cardIndex += 1;
                return (
                  <PullCard key={card.instance_id} card={card} index={cardIndex} delay={delay} hover={hover} />
                );
              })}
            </div>
          </section>
        );
      })}
    </motion.div>
  );
}

function SealedPoolReview({ groups, poolSize, hover }: {
  groups: DraftPoolGroup[];
  poolSize: number;
  hover: PullHover;
}) {
  const { t } = useTranslation("draft");

  return (
    <motion.div initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} className="flex flex-col gap-7">
      <div className="text-center">
        <h2 className="menu-display text-3xl text-white">{t("sealedOpening.poolTitle")}</h2>
        <p className="mt-2 text-sm text-white/50">{t("sealedOpening.poolSubtitle", { count: poolSize })}</p>
      </div>
      {groups.map((group) => (
        <section key={group.kind}>
          <h3 className="mb-3 text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-400">
            {t(POOL_GROUP_LABEL_KEYS[group.kind])} ({group.total})
          </h3>
          <div className="grid grid-cols-3 gap-2 sm:grid-cols-4 md:grid-cols-5 lg:grid-cols-6 xl:grid-cols-8">
            {group.cards.map(({ card, count }, index) => (
              <div key={card.instance_id} className="relative">
                <PullCard card={card} index={index} hover={hover} />
                {count > 1 && (
                  <span className="absolute right-1 top-1 flex h-5 min-w-5 items-center justify-center rounded-full bg-black/75 px-1 text-[10px] font-bold text-white ring-1 ring-white/15">
                    {count}
                  </span>
                )}
              </div>
            ))}
          </div>
        </section>
      ))}
    </motion.div>
  );
}

/** Displays the engine-provided sealed packs, one at a time or all at once, before deckbuilding. */
export function SealedPackOpening({ view, onComplete }: SealedPackOpeningProps) {
  const { t } = useTranslation("draft");
  const packs = view.sealed_packs ?? [];
  const [packIndex, setPackIndex] = useState(0);
  const [opened, setOpened] = useState(false);
  const [openAllMode, setOpenAllMode] = useState(false);
  const [hoveredPull, setHoveredPull] = useState<HoveredPull | null>(null);
  const cardPreviewMode = usePreferencesStore((s) => s.draftCardPreviewMode);
  const dismissPreview = useCallback(() => setHoveredPull(null), []);
  const refreshPreview = useCallback((pull: HoveredPull) => {
    setHoveredPull((current) => current?.instanceId === pull.instanceId ? pull : current);
  }, []);
  const hover = { openId: hoveredPull?.instanceId ?? null, show: setHoveredPull, refresh: refreshPreview };

  useEffect(() => {
    setOpened(false);
  }, [packIndex]);

  // A card swapped out under the pointer never reports leaving it.
  useEffect(() => {
    setHoveredPull(null);
  }, [packIndex, opened, openAllMode]);

  if (packs.length === 0) return null;

  const packNumber = packIndex + 1;
  const showReview = packIndex >= packs.length;
  const advance = () => setPackIndex((current) => current + 1);
  const allRevealed = showReview || openAllMode;
  const hasPacksToOpen = !allRevealed && (!opened || packNumber < packs.length);

  return (
    <div className="mx-auto w-full max-w-6xl pb-4" aria-live="polite">
      {/* Centered, so the fixed corner chrome never covers a button. */}
      <div
        data-sealed-action-bar
        className="sticky top-0 z-20 mb-5 flex flex-wrap items-center justify-center gap-3 border-b border-white/10 bg-slate-950/95 py-3 backdrop-blur-md"
      >
        {hasPacksToOpen && (
          <button
            type="button"
            onClick={() => setOpenAllMode(true)}
            className={menuButtonClass({ tone: "slate", size: "sm" })}
          >
            {t("sealedOpening.openAllPacks")}
          </button>
        )}
        <button
          type="button"
          onClick={onComplete}
          className={menuButtonClass({ tone: "emerald", size: "sm" })}
        >
          {allRevealed ? t("sealedOpening.buildDeck") : t("sealedOpening.skipToBuilder")}
        </button>
      </div>
      {!showReview && (
        <div className="mb-5 flex flex-col items-center gap-3 text-center">
          <div>
            <h1 className="menu-display text-3xl text-white">{t("sealedOpening.title")}</h1>
            <p className="mt-2 text-sm text-white/50">
              {t("sealedOpening.subtitle", { count: view.pack_count })}
            </p>
          </div>
        </div>
      )}
      <AnimatePresence mode="wait">
        {showReview ? (
          <SealedPoolReview
            key="pool-review"
            groups={view.pool_groups.type_groups}
            poolSize={view.pool.length}
            hover={hover}
          />
        ) : openAllMode ? (
          <OpenedAllPacks
            key="opened-all"
            packs={packs.slice(packIndex)}
            startPackNumber={packNumber}
            packCount={packs.length}
            hover={hover}
          />
        ) : opened ? (
          <OpenedPack
            key={`opened-${packIndex}`}
            cards={packs[packIndex]}
            packNumber={packNumber}
            packCount={packs.length}
            onNext={advance}
            hover={hover}
          />
        ) : (
          <PackBack
            key={`closed-${packIndex}`}
            packNumber={packNumber}
            packCount={packs.length}
            onOpen={() => setOpened(true)}
          />
        )}
      </AnimatePresence>
      <HoverCardPreview
        card={hoveredPull?.info ?? null}
        mode={cardPreviewMode}
        hoverDelayMs={0}
        mobileLayout="compact"
        onDismiss={dismissPreview}
      />
    </div>
  );
}

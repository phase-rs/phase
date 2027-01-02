import { motion, AnimatePresence } from "framer-motion";
import { useTranslation } from "react-i18next";
import type { ScryfallCard } from "../../services/scryfall";
import { useCardImage } from "../../hooks/useCardImage";
import { useLongPress } from "../../hooks/useLongPress";
import type { BrowserLegalityFilter } from "./CardSearch";
import { LegalityBadge } from "./LegalityBadge";
import { mouseHoverPreview, type CardHoverHandler } from "./hoverPreview";

interface CardGridProps {
  cards: ScryfallCard[];
  onAddCard: (card: ScryfallCard, scope?: string) => void;
  /**
   * F2: the search scope the results were fetched under. Tiles report it back
   * on add so a tile from a previous scope — e.g. one still animating out
   * after the result array cleared — cannot add from the new scope.
   */
  scopeKey?: string;
  onCardHover?: CardHoverHandler;
  cardCounts?: Map<string, number>;
  legalityFormat?: BrowserLegalityFilter;
}

export function CardGrid({
  cards,
  onAddCard,
  onCardHover,
  cardCounts,
  legalityFormat = "all",
  scopeKey,
}: CardGridProps) {
  return (
    <div className="grid auto-rows-min grid-cols-[repeat(auto-fill,minmax(110px,1fr))] gap-2 overflow-y-auto p-2 sm:grid-cols-[repeat(auto-fill,minmax(130px,1fr))]">
      <AnimatePresence mode="popLayout">
        {cards.map((card) => (
          <CardGridTile
            key={card.id ?? card.name}
            card={card}
            count={cardCounts?.get(card.name)}
            legalityFormat={legalityFormat}
            onAddCard={onAddCard}
            scope={scopeKey}
            onCardHover={onCardHover}
          />
        ))}
      </AnimatePresence>
    </div>
  );
}

interface CardGridTileProps {
  card: ScryfallCard;
  count: number | undefined;
  legalityFormat: BrowserLegalityFilter;
  onAddCard: (card: ScryfallCard, scope?: string) => void;
  scope?: string;
  onCardHover?: CardHoverHandler;
}

function CardGridTile({
  card,
  count,
  legalityFormat,
  onAddCard,
  scope,
  onCardHover,
}: CardGridTileProps) {
  const { t } = useTranslation("deck-builder");
  const { src, isLoading, advanceFailedSource } = useCardImage(card.name, {
    oracleId: card.oracle_id,
    scryfallId: card.id,
    size: "art_crop",
  });
  const hoverInfo = { name: card.name, scryfallId: card.id };

  // Touch model (mirrors MobileHandDrawer's DrawerCard): tap adds the card,
  // long-press opens the preview. firedRef suppresses the click that follows a
  // long-press so a long-press never also adds the card. Desktop is unaffected
  // (handlers are touch-only; hover still drives the preview).
  const { handlers, firedRef } = useLongPress(() => onCardHover?.(hoverInfo));

  // F3: no client-side eligibility predicate. The engine already filtered
  // the rendered batch (format legality plus color identity for the active
  // scope), so membership is authoritative; the scope guard in DeckBuilder
  // refuses adds from a stale scope. Badges below stay display-only.
  const handleClick = () => {
    if (firedRef.current) {
      firedRef.current = false;
      return;
    }
    onAddCard(card, scope);
  };

  return (
    <motion.button
      type="button"
      layout
      initial={{ opacity: 0, scale: 0.9 }}
      animate={{ opacity: 1, scale: 1 }}
      exit={{ opacity: 0, scale: 0.9 }}
      transition={{ duration: 0.15 }}
      onClick={handleClick}
      {...mouseHoverPreview(onCardHover, hoverInfo)}
      {...handlers}
      title={t("grid.addCard", { name: card.name })}
      className="group relative cursor-pointer overflow-hidden rounded-lg transition-transform hover:scale-105 ring-2 ring-transparent hover:ring-green-500"
    >
      {src ? (
        <img
          src={src}
          alt={card.name}
          className="aspect-[4/3] w-full rounded-lg object-cover"
          loading="lazy"
          onError={() => advanceFailedSource?.(src)}
        />
      ) : (
        <div className={`flex aspect-[4/3] w-full items-center justify-center rounded-lg bg-gray-800 text-xs text-gray-400 ${isLoading ? "animate-pulse" : ""}`}>
          {card.name}
        </div>
      )}

      {/* Legality badge (display only; eligibility comes from engine membership) */}
      {legalityFormat !== "all" && (
        <div className="absolute left-1 top-1">
          {card.legalities && <LegalityBadge legalities={card.legalities} format={legalityFormat} />}
        </div>
      )}

      {/* Card count badge */}
      {count !== undefined && count > 0 && (
        <div className="absolute right-1 top-1 flex h-5 w-5 items-center justify-center rounded-full bg-blue-600 text-[10px] font-bold text-white shadow">
          {count}
        </div>
      )}

      {/* Card name - always visible */}
      <div className="pointer-events-none absolute bottom-0 left-0 right-0 bg-black/70 px-1.5 py-0.5 text-[10px] text-white truncate">
        {card.name}
      </div>
    </motion.button>
  );
}

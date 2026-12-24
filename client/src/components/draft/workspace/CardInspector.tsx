import { useTranslation } from "react-i18next";

import type { CardPrinting } from "../../../adapter/types";
import { useCardSupport } from "../../../hooks/useCardSupport";
import { useEngineCardData } from "../../../hooks/useEngineCardData";
import { formatTypeLine } from "../../../viewmodel/cardProps";
import type { CardHoverInfo } from "../../card/CardPreview";
import { getCardImageSrcSetProps } from "../../card/cardImageSrcSet";
import { UnsupportedGapList } from "../../deck-builder/UnsupportedGapList";
import { RichLabel } from "../../mana/RichLabel";
import { useDraftCardFace } from "../DraftCardFace";

/** A card to inspect: its hover identity, and the owner's opened printing when the card shows one. */
export interface InspectedCardInfo extends CardHoverInfo {
  printing?: CardPrinting;
}

/**
 * A docked card inspector: the hovered or focused card at a large size, with
 * its name, type line and rules text from the engine's card data. The art comes
 * from the same card face the boards show, so the exact printing matches.
 */
export function CardInspector({ card, emptyLabel }: { card: InspectedCardInfo | null; emptyLabel: string }) {
  if (card === null) {
    return (
      <div
        data-card-inspector=""
        className="flex aspect-[488/340] items-center justify-center rounded-[8px] border border-dashed border-white/15 px-4 text-center text-xs text-fg-muted"
      >
        {emptyLabel}
      </div>
    );
  }
  const printing = card.sourcePrinting;
  return (
    <InspectedCard
      key={`${card.name}:${printing?.setCode ?? ""}:${printing?.collectorNumber ?? ""}`}
      card={card}
    />
  );
}

function InspectedCard({ card }: { card: InspectedCardInfo }) {
  // The owner's opened printing, as the board card it came from shows it.
  const { src, rungs, displayName } = useDraftCardFace(card.name, card.sourcePrinting, card.printing);
  const face = useEngineCardData(card.name);
  const support = useCardSupport(card.name);
  const { t } = useTranslation("draft");
  const faces = face ? [face, ...(face.other_faces ?? [])] : [];
  return (
    <figure data-card-inspector={card.name} className="flex gap-3">
      <div className="w-40 shrink-0">
        {src === null ? (
          <span
            role="img"
            aria-label={displayName}
            className="flex aspect-[488/680] items-start rounded-[4.75%] bg-neutral-900 px-2 py-1 text-xs text-white/80"
          >
            {displayName}
          </span>
        ) : (
          <img
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displayName}
            draggable={false}
            className="aspect-[488/680] w-full rounded-[4.75%] object-cover shadow-lg"
          />
        )}
      </div>
      <figcaption className="flex min-w-0 flex-1 flex-col gap-1 text-xs">
        {!face && <h3 className="font-display text-sm font-semibold text-fg">{displayName}</h3>}
        {support !== null && support.status !== "supported" && (
          <div data-card-inspector-support={support.status} className="rounded border border-amber-400/30 bg-amber-500/10 p-1.5">
            <p className="mb-1 text-amber-200">
              {t(support.status === "unknown" ? "cardSupport.unknown" : "cardSupport.unsupported")}
            </p>
            {support.status === "unsupported" && <UnsupportedGapList card={support.card} />}
          </div>
        )}
        {faces.map((part) => (
          <section key={part.name} className="flex flex-col gap-1 [&+section]:mt-2">
            <h3 className="font-display text-sm font-semibold text-fg">{part.name}</h3>
            <p data-card-inspector-type className="text-fg-muted">
              {part.localized_type_line ?? formatTypeLine(part.card_type)}
            </p>
            {part.oracle_text && (
              <RichLabel
                text={part.oracle_text}
                size="xs"
                className="block whitespace-pre-line leading-snug text-fg"
              />
            )}
          </section>
        ))}
      </figcaption>
    </figure>
  );
}

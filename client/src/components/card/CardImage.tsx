import { CardFoilImage, type CardFoilTilt } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { useTranslation } from "react-i18next";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useEngineCardData } from "../../hooks/useEngineCardData.ts";
import type { TokenSearchFilters } from "../../services/scryfall.ts";
import type { CardPrinting, FaceDownCause, PrintedRef, TokenImageRef } from "../../adapter/types.ts";
import { faceDownMarkerName, faceDownMarkerRef } from "./faceDownMarker.ts";
import { getBevelBorderStyle } from "./cardFrame.ts";
import { getCardImageSrcSetProps } from "./cardImageSrcSet.ts";
import { useTileFace, type TileFace } from "./useTileFace.ts";
import { CardArtFallback } from "./CardArtFallback.tsx";
import { HeldPicture } from "./HeldPicture.tsx";
import { useHeldPicture } from "../../hooks/useHeldPicture.ts";
import { CardBackFallback } from "./CardBackFallback.tsx";
import { UnimplementedMechanicsBadge } from "./UnimplementedMechanicsBadge.tsx";
import { ManaSymbol } from "../mana/ManaSymbol.tsx";

interface CardImageProps {
  cardName: string;
  size?: "small" | "normal" | "large";
  faceIndex?: number;
  className?: string;
  tapped?: boolean;
  unimplementedMechanics?: string[];
  colors?: string[];
  isToken?: boolean;
  tokenFilters?: TokenSearchFilters;
  tokenImageRef?: TokenImageRef | null;
  faceDown?: boolean;
  sleeve?: import("../../services/sleeves.ts").BackPresentation;
  /**
   * Which keyword action turned the permanent face down. Selects the marker
   * token paper play uses (Morph / Manifest / A Mysterious Creature); without
   * it — or for a cause with no printed marker — the generic card back stays.
   */
  faceDownCause?: FaceDownCause | null;
  /**
   * Renders a {T} symbol overlay in the corner to mark a tapped battlefield
   * permanent. Used by selection modals — which display cards upright rather
   * than rotated — so the player can still tell tapped permanents apart.
   * Distinct from `tapped`, which rotates the card 90° (board rendering).
   */
  tapIndicator?: boolean;
  /** Marks where the image prints the name, so arrows keep clear of it. */
  labelsName?: boolean;
  /**
   * Canonical lookup id from `printed_ref.oracle_id` (battlefield call sites).
   * When provided, the image is resolved by oracle id + `faceName`, which is
   * the only correct path for MDFCs played as Scryfall's back face.
   */
  oracleId?: string;
  faceName?: string;
  /** Engine-delivered printing; the image facade owns the viewer preference. */
  ownerPrinting?: CardPrinting | null;
  ownerPrintedRef?: PrintedRef | null;
  foilHidden?: boolean;
  foilObjectId?: number;
  foilTilt?: CardFoilTilt;
  /** The board permanent this shows, when it may take over a pile's tile. */
  heldPictureOf?: number;
  /**
   * Oracle text rendered inside the broken-image fallback when the image fails
   * to load. If omitted, the component looks it up via the engine card database.
   */
  oracleText?: string;
  /** Set by a board tile: the card then marks the face it has painted. */
  tileFace?: TileFace;
  /** A battlefield permanent: a name tile (or its card back) stays under the art until the art has painted. */
  battlefieldTile?: boolean;
}

/** Where an image prints the name, in shares of the card. A battle or Room is printed lying
 *  on its side: its names, two on a Room, run up the left edge. A flip card has its other
 *  name upside down at the bottom. */
const NAME_PLACES = {
  top: "left-[2%] top-[1%] h-[11.5%] w-[70%]",
  leftEdge: "left-[3%] top-[4%] h-[87%] w-[11%]",
  bottom: "left-[28%] top-[84.5%] h-[7.5%] w-[68%]",
};

export function CardImage({
  cardName,
  size = "normal",
  faceIndex,
  className = "",
  tapped = false,
  unimplementedMechanics,
  colors,
  isToken = false,
  tokenFilters,
  tokenImageRef,
  faceDown = false,
  sleeve,
  faceDownCause,
  tapIndicator = false,
  labelsName = false,
  oracleId,
  faceName,
  ownerPrinting,
  ownerPrintedRef,
  foilHidden,
  foilObjectId,
  foilTilt,
  heldPictureOf,
  oracleText,
  tileFace: board,
  battlefieldTile = false,
}: CardImageProps) {
  const { t } = useTranslation("game");
  // A face-down permanent shows the marker token for the ability that turned it
  // face down, the way paper play does. With no marker (unknown cause, or the
  // Ixidron class, which has no printing) the lookup is skipped entirely and the
  // generic card back is rendered exactly as before.
  const faceDownMarker = faceDownMarkerRef(faceDown, faceDownCause);
  const { src, isLoading, isRotated, isFlip, rungs, advanceFailedSource, ownerFace } = useCardImage(faceDown ? "" : cardName, {
    size,
    faceIndex,
    isToken: faceDown ? faceDownMarker !== null : isToken,
    tokenFilters: faceDown ? undefined : tokenFilters,
    tokenImageRef: faceDown ? (faceDownMarker ?? undefined) : tokenImageRef,
    oracleId: faceDown ? undefined : oracleId,
    faceName: faceDown ? undefined : faceName,
    ownerPrinting: faceDown ? undefined : ownerPrinting,
    ownerPrintedRef: faceDown ? undefined : ownerPrintedRef,
  });
  const { picture, onLoad: onOwnPicture, drop: dropHeldPicture } = useHeldPicture(heldPictureOf);
  const heldPicture = faceDown ? null : picture;
  // Only resolve rules text when the art lookup has definitively failed. On the
  // first render `src` is null for every card while useCardImage is loading; an
  // eager fallback lookup here used to make all seven mulligan cards initialize
  // card-data queries even though their artwork resolved a moment later.
  const showArtFallback = !faceDown && !isLoading && !src;
  const fallbackData = useEngineCardData(
    showArtFallback && oracleText == null ? cardName : null,
  );
  const resolvedOracleText = oracleText ?? fallbackData?.oracle_text ?? undefined;

  const responsive = getCardImageSrcSetProps(src, rungs);
  const tileFace = useTileFace(
    board,
    src,
    responsive?.srcSet,
    faceDown ? !(faceDownMarker && src) : !src && !isLoading,
    advanceFailedSource,
  );

  const tappedStyle = tapped ? "rotate-[90deg] origin-center" : "";
  const baseClasses = `w-[var(--card-w)] h-[var(--card-h)] rounded-lg transition-transform duration-200 ${tappedStyle} ${className}`;

  const borderStyle = colors
    ? getBevelBorderStyle(colors)
    : undefined;

  // Genuinely still resolving art: pulse until the async lookup settles. A
  // card re-resolving its art (a reload of the same card elsewhere, a printings
  // fetch) keeps showing its last good image, which the hook hands back as `src`.
  if (!battlefieldTile && !faceDown && isLoading && !src) {
    return (
      <div
        className={`${baseClasses} bg-gray-700 shadow-md animate-pulse`}
        style={borderStyle ?? { border: "1px solid #4b5563" }}
        aria-label={t("card.loading", { name: cardName })}
      />
    );
  }

  const renderedAlt = faceDown
    ? (faceDownMarkerName(true, faceDownCause) ?? t("card.faceDownName"))
    : cardName;

  const tileStyle = borderStyle ?? { border: "1px solid #4b5563" };
  const artSrc = faceDown && !faceDownMarker ? null : src;

  return (
    <div className="relative inline-block w-fit select-none" data-painted-face={tileFace.painted}>
      {battlefieldTile && artSrc && (
        <div aria-hidden="true" className="absolute inset-0">
          {faceDown
            ? <CardBackFallback sleeve={sleeve} className={baseClasses} style={tileStyle} />
            : <CardArtFallback underArt name={cardName} className={baseClasses} style={tileStyle} />}
        </div>
      )}
      {faceDown && (!faceDownMarker || !src) ? (
        <CardBackFallback
          sleeve={sleeve}
          className={`${baseClasses} shadow-lg`}
          style={borderStyle ?? { border: "1px solid #4b5563" }}
        />
      ) : !src ? (
        // Swapped in place of the `<img>` rather than early-returned, so the
        // overlay badges below stay on screen: an artless card must not also
        // lose its unimplemented-mechanics warning.
        <CardArtFallback
          name={fallbackData?.name ?? cardName}
          oracleText={resolvedOracleText}
          className={baseClasses}
          style={borderStyle ?? { border: "1px solid #4b5563" }}
        />
      ) : (
        <CardFoilImage
          ownerFace={ownerFace}
          foilHidden={foilHidden}
          foilObjectId={foilObjectId}
          foilTilt={foilTilt}
          src={src}
          {...responsive}
          alt={renderedAlt}
          draggable={false}
          onLoad={(event) => {
            tileFace.onLoad?.(event);
            onOwnPicture?.(event);
          }}
          onError={() => {
            dropHeldPicture();
            advanceFailedSource?.(src);
          }}
          className={`${baseClasses} shadow-lg object-cover ${battlefieldTile ? "relative" : ""}`}
          style={tileFace.hidePicture ? { ...tileStyle, opacity: 0 } : tileStyle}
        />
      )}
      {heldPicture && !showArtFallback && (
        <HeldPicture picture={heldPicture} className="pointer-events-none absolute inset-0 h-full w-full rounded-lg object-cover" />
      )}
      {/* Card backs and markers have no name, and the text tile labels its own heading. */}
      {labelsName && src && !faceDown && (isRotated ? [NAME_PLACES.leftEdge] : isFlip ? [NAME_PLACES.top, NAME_PLACES.bottom] : [NAME_PLACES.top])
        .map((place) => <div key={place} data-card-label="name" aria-hidden className={`pointer-events-none absolute ${place}`} />)}
      <UnimplementedMechanicsBadge mechanics={unimplementedMechanics} variant="overlay" />
      {tapIndicator && (
        <span
          className="absolute top-1 right-1 flex items-center justify-center rounded-full bg-black/70 p-1 shadow-md ring-1 ring-white/20"
          title={t("card.tapped")}
          aria-label={t("card.tapped")}
        >
          <ManaSymbol shard="T" size="sm" />
        </span>
      )}
    </div>
  );
}

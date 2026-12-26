import { CardFoilImage } from "./cardVfx/CardFoilOverlay.tsx";
import type { ImgHTMLAttributes, ReactNode } from "react";
import { useEffect, useRef } from "react";

import type { CardPrinting, GameObject, PrintedRef, TokenImageRef } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import type { TokenSearchFilters } from "../../services/scryfall.ts";
import { DecodedCardImage } from "../card/DecodedCardImage.tsx";

export interface AnimationImageSnapshot {
  objectId: number;
  cardName: string;
  faceIndex: number;
  oracleId?: string;
  faceName?: string;
  isToken: boolean;
  tokenFilters?: TokenSearchFilters;
  tokenImageRef?: TokenImageRef | null;
  /** The public marker of a face-down permanent, which shows its back where the marker has no picture. */
  faceDownMarker?: true;
  /** Captured visible carrier value; the viewer preference stays live in the facade. */
  ownerPrinting?: CardPrinting | null;
  /** The identity that goes with that printing, as a stack row holds it. */
  ownerPrintedRef?: PrintedRef | null;
}

export function visibleAnimationImageSnapshot(
  object: GameObject | undefined,
): AnimationImageSnapshot | null {
  if (object?.display_visible_to_viewer !== true) return null;

  const {
    cardName,
    faceIndex,
    oracleId,
    faceName,
    isToken,
    tokenFilters,
    tokenImageRef,
    ownerPrinting,
  } = objectImageProps(object);
  return {
    objectId: object.id,
    cardName,
    faceIndex,
    oracleId,
    faceName,
    isToken,
    tokenFilters,
    tokenImageRef,
    ownerPrinting,
  };
}

/** The face an effect may draw over a permanent that stays on the battlefield.
 *  The board shows a face-down permanent (CR 708.2a) as a back or marker to
 *  everyone, its controller included, so an effect drawn over it has no face
 *  even for a viewer who may look at the card (CR 708.5). */
export function paintedPermanentSnapshot(object: GameObject | undefined): AnimationImageSnapshot | null {
  if (object?.zone === "Battlefield" && object.face_down) return null;
  return visibleAnimationImageSnapshot(object);
}

type AnimationImageAttributes = Omit<
  ImgHTMLAttributes<HTMLImageElement>,
  "alt" | "onError" | "onLoad" | "src" | "srcSet"
>;

interface ResolvedAnimationImageProps extends AnimationImageAttributes {
  snapshot: AnimationImageSnapshot;
  size: "small" | "normal" | "art_crop";
  alt: string;
  fallback: ReactNode;
  /** When supplied, keep this sized image under the face until decode. */
  decodingFallback?: ReactNode;
  onReady?: (image: HTMLImageElement, capturedSrc: string) => void;
  onExhausted?: () => void;
}

export function ResolvedAnimationImage({
  snapshot,
  size,
  alt,
  fallback,
  decodingFallback,
  onReady,
  onExhausted,
  ...imageAttributes
}: ResolvedAnimationImageProps) {
  const { src, isLoading, advanceFailedSource, ownerFace } = useCardImage(snapshot.cardName, {
    size,
    faceIndex: snapshot.faceIndex,
    isToken: snapshot.isToken,
    tokenFilters: snapshot.tokenFilters,
    tokenImageRef: snapshot.tokenImageRef,
    oracleId: snapshot.oracleId,
    faceName: snapshot.faceName,
    ownerPrinting: snapshot.ownerPrinting,
    ownerPrintedRef: snapshot.ownerPrintedRef,
  });
  const settledRef = useRef(false);

  useEffect(() => {
    if (isLoading || src || settledRef.current) return;
    settledRef.current = true;
    onExhausted?.();
  }, [isLoading, onExhausted, src]);

  if (!src) return isLoading && decodingFallback !== undefined ? decodingFallback : fallback;

  const capturedSrc = src;
  if (decodingFallback !== undefined) {
    return (
      <DecodedCardImage
        {...imageAttributes}
        src={capturedSrc}
        alt={alt}
        fallback={decodingFallback}
        onReady={(image) => onReady?.(image, capturedSrc)}
        onFailure={() => advanceFailedSource?.(capturedSrc)}
      />
    );
  }
  return (
    <CardFoilImage
      ownerFace={ownerFace}
      foilObjectId={snapshot.objectId}
      {...imageAttributes}
      src={capturedSrc}
      alt={alt}
      onLoad={(event) => {
        if (settledRef.current) return;
        settledRef.current = true;
        onReady?.(event.currentTarget, capturedSrc);
      }}
      onError={() => advanceFailedSource?.(capturedSrc)}
    />
  );
}

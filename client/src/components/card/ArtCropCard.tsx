import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { memo, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import type { PTColor } from "../../viewmodel/cardProps";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { usePortugueseCardContent } from "../../hooks/usePortugueseCardContent.ts";
import { BattlefieldArtFace } from "./BattlefieldArtFace.tsx";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { isUnbounded, pillsOf, useCounterDisplay } from "../../hooks/useCounterDisplay.ts";
import { cardImageLookup, tokenFiltersForObject } from "../../services/cardImageLookup.ts";
import { faceDownMarkerName, faceDownMarkerRef } from "./faceDownMarker.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { COUNTER_COLORS, computePTDisplay, hasOtherPrintedFace, toRoman } from "../../viewmodel/cardProps.ts";
import { CounterTooltip } from "../ui/CounterTooltip.tsx";
import { LoyaltyBadge } from "../ui/LoyaltyBadge.tsx";
import { CardArtFallback } from "./CardArtFallback.tsx";
import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { CardBackFallback } from "./CardBackFallback.tsx";

interface ArtCropCardProps {
  objectId: number;
  foilHidden?: boolean;
}

const PT_COLORS: Record<PTColor, string> = {
  green: "text-emerald-300",
  red: "text-red-300",
  white: "text-stone-100",
};

export const ArtCropCard = memo(function ArtCropCard({ objectId, foilHidden }: ArtCropCardProps) {
  const { t } = useTranslation("game");
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);
  const counterDisplay = useCounterDisplay(objectId);
  const isMobile = useIsMobile();
  const inspectObject = useUiStore((s) => s.inspectObject);
  // Same rule as `PermanentCard`: the tile always backs a face-down
  // permanent (the live face is blanked per CR 708.2a); the controller's peek
  // is the hover preview (#7547).
  const renderCardBack = obj?.face_down === true;
  const canonicalCardName = obj?.name ?? "";
  const types = obj?.card_types;
  const mainTypes = [...(types?.supertypes ?? []), ...(types?.core_types ?? [])].join(" ");
  const typeLine = types?.subtypes?.length ? `${mainTypes} — ${types.subtypes.join(" ")}` : mainTypes;
  const portuguese = usePortugueseCardContent(renderCardBack ? null : canonicalCardName, typeLine, obj?.token_rules_text);
  const cardName = renderCardBack
    ? (faceDownMarkerName(true, obj?.face_down_cause) ?? t("card.faceDownName"))
    : portuguese?.name ?? canonicalCardName;
  const imageLookup = obj
    ? cardImageLookup(obj)
    : { name: "", faceIndex: 0, oracleId: undefined, faceName: undefined };
  const isToken = obj?.display_source === "Token";
  // A face-down permanent shows the marker token for the ability that turned it
  // face down (Morph / Manifest / A Mysterious Creature), the way paper play
  // does. Without a marker the card back is rendered exactly as before.
  const sleeve = useObjectBack(obj?.id);
  const faceDownMarker = faceDownMarkerRef(obj?.face_down ?? false, obj?.face_down_cause);
  const { src: cardSrc, isLoading: cardLoading, advanceFailedSource, ownerFace } = useCardImage(renderCardBack ? "" : imageLookup.name, {
    size: faceDownMarker ? "normal" : "art_crop",
    faceIndex: imageLookup.faceIndex,
    isToken: renderCardBack ? faceDownMarker !== null : isToken,
    tokenFilters: !renderCardBack && isToken && obj ? tokenFiltersForObject(obj) : undefined,
    tokenImageRef: renderCardBack
      ? (faceDownMarker ?? undefined)
      : isToken && obj
        ? obj.token_image_ref
        : undefined,
    oracleId: renderCardBack ? undefined : imageLookup.oracleId,
    faceName: renderCardBack ? undefined : imageLookup.faceName,
    ownerPrinting: renderCardBack ? undefined : imageLookup.ownerPrinting,
  });

  if (!obj) return null;

  const ptDisplay = computePTDisplay(obj);
  const src = cardSrc;
  const isLoading = renderCardBack ? false : cardLoading;
  // CR 712 vs CR 710: `back_face != null` is NOT "has a second face" — a
  // Kamigawa flip card stores its alternative half in the same slot and has no
  // face 1 to inspect. Use the engine-provided layout discriminant.
  const hasDfc = !renderCardBack && hasOtherPrintedFace(obj);
  // CR 306.5c: the engine already split the loyalty TOTAL out of the pill strip, so this site
  // classifies nothing — it renders the rows it is given, in the order it is given them.
  const counters = pillsOf(counterDisplay);
  const devotionValue = obj.devotion ?? null;
  // --- Dynamic Text Sizing Logic ---
  let ptNumClass = "text-[14px]";
  let ptSlashClass = "text-[13px]";

  if (ptDisplay) {
    const totalChars = String(ptDisplay.power).length + String(ptDisplay.toughness).length;
    if (totalChars >= 6) {
      ptNumClass = "text-[10px] tracking-tighter";
      ptSlashClass = "text-[10px]";
    } else if (totalChars >= 4) {
      ptNumClass = "text-[12px] tracking-tight";
      ptSlashClass = "text-[11px]";
    }
  }

  // Genuinely still resolving art: pulse until the async lookup settles. A
  // card re-resolving its art (a reload of the same card elsewhere, a printings
  // fetch) keeps showing its last good image, which the hook hands back as `src`.
  if (!renderCardBack && isLoading && !src) {
    return (
      <div className="relative" style={{ width: "var(--art-crop-w)", height: "var(--art-crop-h)" }}>
        <div className="absolute inset-0 rounded-[6px] bg-[#151515] p-[3px] shadow-md">
          <div className="w-full h-full rounded-[4.5px] bg-[#222] animate-pulse" />
        </div>
      </div>
    );
  }

  const counterStyle = {
    width: "clamp(13px, calc(var(--art-crop-w) * 0.24), 20px)",
    height: "clamp(13px, calc(var(--art-crop-w) * 0.24), 20px)",
    fontSize: "clamp(6.5px, calc(var(--art-crop-h) * 0.085), 9px)",
  } as CSSProperties;
  const ptNumStyle = {
    fontSize: "clamp(9px, calc(var(--art-crop-h) * 0.145), 14px)",
  } as CSSProperties;
  const ptSlashStyle = {
    fontSize: "clamp(8px, calc(var(--art-crop-h) * 0.13), 13px)",
  } as CSSProperties;

  return (
    <div className="relative select-none drop-shadow-[0_4px_6px_rgba(0,0,0,0.6)]" style={{ width: "var(--art-crop-w)", height: "var(--art-crop-h)" }}>

      <BattlefieldArtFace
        name={cardName}
        cost={obj.mana_cost}
        typeLine={portuguese?.type_line}
        rules={portuguese?.oracle_text}
        faceDown={renderCardBack}
        art={
          renderCardBack && (!faceDownMarker || !src) ? (
            <CardBackFallback sleeve={sleeve} className="absolute inset-0 h-full w-full" />
          ) : src ? (
            <CardFoilImage
              ownerFace={ownerFace}
              foilHidden={foilHidden}
              foilObjectId={objectId}
              src={src}
              alt={cardName}
              draggable={false}
              onError={() => advanceFailedSource?.(src)}
              className={renderCardBack ? "absolute inset-0 size-full object-cover" : "absolute inset-x-0 top-0 h-[76%] w-full object-cover"}
            />
          ) : (
            <CardArtFallback name={cardName} variant="artCrop" className="absolute inset-0 w-full h-full" />
          )
        }
      >
        <div className="absolute top-[22%] right-[4%] z-[60] flex flex-col items-end gap-0.5">
          {counters.map((row) => {
            const type = row.counter;
            // CR 732.2a / CR 701.34a: an accepted counter-growth loop pumps this
            // counter unboundedly — render ∞ instead of the (still-finite) real count.
            const unbounded = isUnbounded(row);
            return (
              <CounterTooltip
                key={type}
                type={type}
                count={row.count}
                isUnbounded={unbounded}
              >
                <span
                  className={`rounded-full flex items-center justify-center font-bold text-white shadow-md border border-black/50 ${COUNTER_COLORS[type] ?? "bg-purple-600"}`}
                  style={counterStyle}
                >
                  {unbounded ? "∞" : row.count}
                </span>
              </CounterTooltip>
            );
          })}
        </div>

        {hasDfc && (
          <button
            type="button"
            className="absolute bottom-1 left-4 z-30 bg-gray-900/90 border border-gray-500 rounded-sm px-1 py-0.5 text-[8px] font-bold text-gray-300 hover:bg-gray-700 hover:text-white cursor-pointer shadow-md"
            onMouseEnter={isMobile ? undefined : () => inspectObject(objectId, 1)}
            onMouseLeave={isMobile ? undefined : () => inspectObject(objectId, 0)}
          >
            {t("card.dfc")}
          </button>
        )}
      </BattlefieldArtFace>

      {/* 5a. CLASS LEVEL BADGE (CR 716) — gold-leaf bookmark */}
      {obj.class_level != null && (
        <div className="absolute -bottom-[3px] -left-[3px] z-20 flex items-center justify-center">
          <div className="rounded-t-[3px] rounded-b-none bg-gradient-to-b from-amber-950 to-stone-900 px-1.5 pt-[3px] pb-[5px] border border-amber-800/60 shadow-[inset_0_1px_1px_rgba(255,255,255,0.15),0_2px_4px_rgba(0,0,0,0.8)] clip-bookmark">
            <span className="font-serif font-bold text-amber-300 text-[10px] leading-none drop-shadow-[0_1px_1px_rgba(0,0,0,0.8)]">
              {toRoman(obj.class_level)}
            </span>
          </div>
        </div>
      )}

      {/* 5b. GOLDEN DEVOTION/TRACKER BADGE */}
      {!isToken && devotionValue != null && (
        <div className="absolute -bottom-[2px] -left-[2px] z-20 flex items-center justify-center">
          <div className="w-[18px] h-[18px] rounded-[2px] bg-gradient-to-br from-[#f2cc59] to-[#c78b1e] border border-[#4a350d] flex items-center justify-center shadow-[inset_0_1px_1px_rgba(255,255,255,0.7),inset_0_-1px_1px_rgba(0,0,0,0.3),0_2px_4px_rgba(0,0,0,0.8)]">
             <span className="font-bold text-[#1a1304] text-[12px] leading-none drop-shadow-[0_1px_0_rgba(255,255,255,0.3)] mt-[1px]">
               {devotionValue}
             </span>
          </div>
        </div>
      )}

      {/* 6. P/T BOX */}
      {ptDisplay && (
        <div className="absolute bottom-[3%] right-[7%] z-20 flex items-baseline [text-shadow:0_1px_3px_black]">
          <span
            className={`font-serif font-black leading-none ${ptNumClass} ${PT_COLORS[ptDisplay.powerColor] || "text-stone-100"}`}
            style={ptNumStyle}
          >
            {ptDisplay.power}
          </span>
          <span
            className={`font-serif font-bold text-stone-400 leading-none mx-[1px] ${ptSlashClass}`}
            style={ptSlashStyle}
          >
            /
          </span>
          <span
            className={`font-serif font-black leading-none ${ptNumClass} ${PT_COLORS[ptDisplay.toughnessColor] || "text-stone-100"}`}
            style={ptNumStyle}
          >
            {ptDisplay.toughness}
          </span>
        </div>
      )}

      {obj.loyalty != null && (
        <LoyaltyBadge
          amount={obj.loyalty}
          kind="total"
          isUnbounded={isUnbounded(counterDisplay.loyalty)}
          size="battlefield"
          reinforcedTopRim
          className="absolute z-30"
          style={{
            position: "absolute",
            fontSize: "clamp(13px, calc(var(--art-crop-h) * 0.19), 22px)",
            bottom: "-5px",
            ...(ptDisplay ? { left: "-5px" } : { right: "-5px" }),
          }}
        />
      )}
    </div>
  );
});

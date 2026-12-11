import type { ComponentProps } from "react";

import { usePortugueseCardContent } from "../../hooks/usePortugueseCardContent.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { computePTDisplay } from "../../viewmodel/cardProps.ts";
import { manaCostToShards } from "../../viewmodel/costLabel.ts";
import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { ManaSymbol } from "../mana/ManaSymbol.tsx";

type FullCardArtFaceProps = ComponentProps<typeof CardFoilImage> & {
  cardName: string;
  objectId?: number | null;
  otherFace?: boolean;
  showCost?: boolean;
  artCrop?: boolean;
};

/** Uses the caller's resolved art and visibility decision. */
export function FullCardArtFace({ artCrop, cardName, objectId, otherFace, showCost, ...image }: FullCardArtFaceProps) {
  if (!artCrop) return <CardFoilImage {...image} />;
  return <ArtCropFace cardName={cardName} objectId={objectId} otherFace={otherFace} showCost={showCost} {...image} />;
}

function ArtCropFace({
  cardName,
  objectId,
  otherFace,
  showCost = true,
  className,
  ...image
}: Omit<FullCardArtFaceProps, "artCrop">) {
  const obj = useGameStore((s) => objectId != null ? s.gameState?.objects[objectId] : undefined);
  const face = otherFace ? obj?.back_face : obj;
  const types = face?.card_types;
  const mainTypes = [...(types?.supertypes ?? []), ...(types?.core_types ?? [])].join(" ");
  const typeLine = types?.subtypes?.length ? `${mainTypes} — ${types.subtypes.join(" ")}` : mainTypes;
  const canonicalName = face?.name || cardName.split(" // ")[0];
  const portuguese = usePortugueseCardContent(
    canonicalName,
    typeLine,
    otherFace ? undefined : obj?.token_rules_text,
  );

  const name = portuguese?.name ?? canonicalName;
  const mana = face?.mana_cost ? manaCostToShards(face.mana_cost) : [];
  const pt = !otherFace && obj ? computePTDisplay(obj) : null;
  const power = pt?.power ?? face?.power;
  const toughness = pt?.toughness ?? face?.toughness;
  const statColor = pt?.powerColor === "green" || pt?.toughnessColor === "green"
    ? "text-emerald-300"
    : pt?.powerColor === "red" || pt?.toughnessColor === "red"
      ? "text-red-300"
      : "text-stone-100";

  return (
    <div
      data-full-card-art-face
      lang="pt-BR"
      className={`isolate @container overflow-hidden rounded-[6%] bg-black ring-1 ring-inset ring-white/20 ${className ?? ""}`}
      style={image.style}
      onPointerDown={image.onPointerDown}
    >
      <div className="relative aspect-[5/7] size-full">
        <CardFoilImage {...image} style={undefined} onPointerDown={undefined} alt={name} className="absolute inset-x-0 top-0 h-[76%] w-full object-cover" />
        <div aria-hidden className="pointer-events-none absolute inset-0 bg-[linear-gradient(180deg,rgba(0,0,0,.8)_0%,transparent_29%,transparent_35%,rgba(0,0,0,.83)_67%,#000_100%)]" />
        {/* The image alt is the accessible name; the overlay repeats it visually, so it is hidden from assistive tech. */}
        <div aria-hidden className="absolute inset-x-[7%] top-[7%] flex items-start justify-between gap-0.5 font-serif text-stone-50 [text-shadow:0_1px_2px_black]">
          <span className={`min-w-0 text-[max(7px,6.5cqi)] leading-tight font-bold ${!showCost && mana.length ? "max-w-[66%]" : ""}`} title={name}>{name}</span>
          {showCost && mana.length > 0 && (
            <span className="flex shrink-0 items-center gap-px">
              {mana.map((shard, index) => (
                <ManaSymbol key={index} shard={shard} size="xs" className="!size-[max(6px,7cqi)] rounded-full bg-stone-200" />
              ))}
            </span>
          )}
        </div>
        <div aria-hidden className="pointer-events-none absolute inset-x-[8%] top-[51%] bottom-[14%] flex flex-col overflow-hidden font-serif text-stone-50 [text-shadow:0_1px_2px_black]">
          {portuguese?.type_line && <div className="text-[max(6px,5.5cqi)] leading-tight font-bold">{portuguese.type_line}</div>}
          {portuguese?.oracle_text && <div className="mt-[3%] whitespace-pre-line text-[max(6px,4.6cqi)] leading-[1.08]">{portuguese.oracle_text}</div>}
        </div>
        {power != null && toughness != null && (
          <div aria-hidden className={`absolute right-[7%] bottom-[3%] font-serif text-[11cqi] leading-none font-bold [text-shadow:0_1px_3px_black] ${statColor}`}>
            {power}/{toughness}
          </div>
        )}
      </div>
    </div>
  );
}

import type { Keyword } from "../../adapter/types";
import {
  KEYWORD_QUALITY_ART,
  KEYWORD_QUALITY_BASE_SHAPES,
  KEYWORD_QUALITY_CENTER,
  KEYWORD_QUALITY_MANA_COLORS,
  keywordQualitySymbolOffset,
  type KeywordQualityArt,
  type KeywordQualityShape,
} from "./keywordQualityArt";
import { keywordDrawingOverflows, keywordIcon, keywordQualifier, keywordQualityKey, keywordQualityShape, keywordVariant, type KeywordQualifier } from "./keywordIcons";

function markerArtTransform(offset: { readonly x: number; readonly y: number } | undefined): string | undefined {
  return offset && (offset.x !== 0 || offset.y !== 0) ? `translate(${offset.x} ${offset.y})` : undefined;
}

function QualitySymbol({ art, fill, outline, shape, quality }: {
  art: KeywordQualityArt;
  fill: string;
  outline: string;
  shape: KeywordQualityShape;
  quality: keyof typeof KEYWORD_QUALITY_ART;
}) {
  const symbol = (
    <>
      <path d={art.path} fill={fill} fillRule={art.evenOdd ? "evenodd" : "nonzero"} />
      {art.disc && (
        <path d={art.disc} fill={fill} stroke={outline} strokeWidth={1} paintOrder="stroke" />
      )}
    </>
  );
  const transforms: string[] = [];
  const offset = keywordQualitySymbolOffset(shape, quality);
  if (offset.x !== 0 || offset.y !== 0) {
    transforms.push(`translate(${offset.x} ${offset.y})`);
  }
  if (art.scale !== undefined) {
    const { x, y } = KEYWORD_QUALITY_CENTER;
    transforms.push(`translate(${x} ${y}) scale(${art.scale}) translate(${-x} ${-y})`);
  }
  return transforms.length > 0
    ? <g transform={transforms.join(" ")}>{symbol}</g>
    : symbol;
}

/** The keyword drawing on the 24-unit art grid. Shared by the standalone icon and the marker. */
export function KeywordDrawing({ keyword }: { keyword: Keyword }) {
  const qualityShape = keywordQualityShape(keyword);
  const quality = keywordQualityKey(keyword);
  if (qualityShape && quality) {
    const baseShape = KEYWORD_QUALITY_BASE_SHAPES[qualityShape];
    const art = KEYWORD_QUALITY_ART[quality];
    const palette = quality in KEYWORD_QUALITY_MANA_COLORS
      ? KEYWORD_QUALITY_MANA_COLORS[quality as keyof typeof KEYWORD_QUALITY_MANA_COLORS]
      : undefined;
    if (palette) {
      return (
        <>
          <path
            d={baseShape}
            fill={palette.fill}
            stroke={quality === "Black" ? "#cbd5e1" : "none"}
            strokeWidth={quality === "Black" ? 1.8 : undefined}
            strokeLinejoin="round"
          />
          <QualitySymbol art={art} fill={palette.ink} outline={palette.fill} shape={qualityShape} quality={quality} />
        </>
      );
    }
    return (
      <>
        <path d={baseShape} fill="none" stroke="currentColor" strokeWidth={2.4} strokeLinejoin="round" />
        <QualitySymbol art={art} fill="currentColor" outline="none" shape={qualityShape} quality={quality} />
      </>
    );
  }
  const spec = keywordIcon(keyword);
  return (
    <path
      d={spec.path}
      fillRule={spec.evenOdd ? "evenodd" : "nonzero"}
      transform={markerArtTransform(spec.offset)}
    />
  );
}

/** The optional cost/count badge; an HTML element in both the icon and the marker. */
export function KeywordCornerBadge({ qualifier }: { qualifier: KeywordQualifier }) {
  if (!qualifier.path && !qualifier.text) return null;
  return (
    <span className="absolute -bottom-[0.18em] -right-[0.25em] flex h-[0.85em] min-w-[0.85em] items-center justify-center rounded-sm bg-slate-950 text-white ring-1 ring-white/50" style={{ fontSize: "0.65em" }}>
      {qualifier.path ? (
        <svg viewBox="0 0 24 24" className="h-full w-full" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"><path d={qualifier.path} /></svg>
      ) : <span className="font-bold leading-none">{qualifier.text}</span>}
    </span>
  );
}

/** Decorative: the enclosing marker/detail row supplies the accessible name. */
export function KeywordIcon({ keyword }: { keyword: Keyword }) {
  const variant = keywordVariant(keyword);
  return (
    <span aria-hidden="true" data-keyword-icon={variant} className="relative inline-flex h-full w-full items-center justify-center">
      <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor" overflow={keywordDrawingOverflows(keyword) ? "visible" : undefined}>
        <KeywordDrawing keyword={keyword} />
      </svg>
      {!keywordQualityShape(keyword) && <KeywordCornerBadge qualifier={keywordQualifier(keyword)} />}
    </span>
  );
}

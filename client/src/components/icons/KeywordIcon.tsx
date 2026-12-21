import type { Keyword } from "../../adapter/types";
import {
  KEYWORD_QUALITY_ART,
  KEYWORD_QUALITY_BASE_SHAPES,
  KEYWORD_QUALITY_CENTER,
  KEYWORD_QUALITY_MANA_COLORS,
  type KeywordQualityArt,
} from "./keywordQualityArt";
import { keywordIcon, keywordQualifier, keywordQualityKey, keywordVariant } from "./keywordIcons";

function QualitySymbol({ art, fill, outline }: {
  art: KeywordQualityArt;
  fill: string;
  outline: string;
}) {
  const symbol = (
    <>
      <path d={art.path} fill={fill} fillRule={art.evenOdd ? "evenodd" : "nonzero"} />
      {art.disc && (
        <path d={art.disc} fill={fill} stroke={outline} strokeWidth={1} paintOrder="stroke" />
      )}
    </>
  );
  if (art.scale === undefined) return symbol;
  const { x, y } = KEYWORD_QUALITY_CENTER;
  return <g transform={`translate(${x} ${y}) scale(${art.scale}) translate(${-x} ${-y})`}>{symbol}</g>;
}

/** Decorative: the enclosing marker/detail row supplies the accessible name. */
export function KeywordIcon({ keyword }: { keyword: Keyword }) {
  const variant = keywordVariant(keyword);
  const quality = keywordQualityKey(keyword);
  if ((variant === "Protection" || variant === "HexproofFrom") && quality) {
    const baseShape = KEYWORD_QUALITY_BASE_SHAPES[variant];
    const art = KEYWORD_QUALITY_ART[quality];
    const palette = quality in KEYWORD_QUALITY_MANA_COLORS
      ? KEYWORD_QUALITY_MANA_COLORS[quality as keyof typeof KEYWORD_QUALITY_MANA_COLORS]
      : undefined;
    return (
      <span aria-hidden="true" data-keyword-icon={variant} className="relative inline-flex h-full w-full items-center justify-center">
        {palette ? (
          <svg viewBox="0 0 24 24" className="h-full w-full">
            <path
              d={baseShape}
              fill={palette.fill}
              stroke={quality === "Black" ? "#cbd5e1" : "none"}
              strokeWidth={quality === "Black" ? 1.8 : undefined}
              strokeLinejoin="round"
            />
            <QualitySymbol art={art} fill={palette.ink} outline={palette.fill} />
          </svg>
        ) : (
          <svg viewBox="0 0 24 24" className="h-full w-full">
            <path d={baseShape} fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinejoin="round" />
            <QualitySymbol art={art} fill="currentColor" outline="none" />
          </svg>
        )}
      </span>
    );
  }
  const spec = keywordIcon(keyword);
  const qualifier = keywordQualifier(keyword);
  return (
    <span aria-hidden="true" data-keyword-icon={variant} className="relative inline-flex h-full w-full items-center justify-center">
      <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor">
        <path d={spec.path} fillRule={spec.evenOdd ? "evenodd" : "nonzero"} />
      </svg>
      {(qualifier.path || qualifier.text) && (
        <span className="absolute -bottom-[0.18em] -right-[0.25em] flex h-[0.85em] min-w-[0.85em] items-center justify-center rounded-sm bg-slate-950 text-white ring-1 ring-white/50" style={{ fontSize: "0.65em" }}>
          {qualifier.path ? (
            <svg viewBox="0 0 24 24" className="h-full w-full" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"><path d={qualifier.path} /></svg>
          ) : <span className="font-bold leading-none">{qualifier.text}</span>}
        </span>
      )}
    </span>
  );
}

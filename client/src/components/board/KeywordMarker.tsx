import type { Keyword } from "../../adapter/types";
import { KeywordCornerBadge, KeywordDrawing } from "../icons/KeywordIcon";
import { keywordDrawingOverflows, keywordQualifier, keywordQualityKey, keywordVariant } from "../icons/keywordIcons";

const ICON_X = 5.12;
const ICON_Y = 5.12;
const ICON_SIZE = 21.76;

/** The ring every round marker shares. SVG keeps it even where a border or an inset rounds each side on its own. */
export function MarkerCircle() {
  return <circle data-marker-frame cx="16" cy="16" r="14.5" fill="#080f20" stroke="#cbd5e1" strokeWidth="1.5" />;
}

/** Shape carries provenance independently of hue. The glyph stays upright. */
export function KeywordMarker({ keyword, diamond }: { keyword: Keyword; diamond: boolean }) {
  const variant = keywordVariant(keyword);
  const quality = keywordQualityKey(keyword);
  const qualifier = keywordQualifier(keyword);
  return (
    <span data-marker-shape={diamond ? "diamond" : "circle"} className="relative block aspect-square h-full max-w-full text-white">
      <svg viewBox="0 0 32 32" className="absolute inset-0 h-full w-full" aria-hidden="true">
        {diamond
          ? <path data-marker-frame d="M16 1 31 16 16 31 1 16Z" fill="#080f20" stroke="#f6c453" strokeWidth="2" />
          : <MarkerCircle />}
        <g data-keyword-icon={variant} aria-hidden="true">
          <svg x={ICON_X} y={ICON_Y} width={ICON_SIZE} height={ICON_SIZE} viewBox="0 0 24 24" fill="currentColor" overflow={keywordDrawingOverflows(keyword) ? "visible" : undefined}>
            <KeywordDrawing keyword={keyword} />
          </svg>
        </g>
      </svg>
      {/* All creature types share the paw, so the letters tell them apart. */}
      {(!quality || quality === "CreatureType") && (qualifier.path || qualifier.text) && (
        <span aria-hidden="true" className="absolute inset-[16%] text-[0.68em]">
          <KeywordCornerBadge qualifier={qualifier} />
        </span>
      )}
    </span>
  );
}

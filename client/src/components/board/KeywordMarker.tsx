import type { Keyword } from "../../adapter/types";
import { KeywordIcon } from "../icons/KeywordIcon";

/** The ring every round marker shares. SVG keeps it even where a border or an inset rounds each side on its own. */
export function MarkerCircle() {
  return <circle cx="16" cy="16" r="14.5" fill="#080f20" stroke="#cbd5e1" strokeWidth="1.5" />;
}

/** Shape carries provenance independently of hue. The glyph stays upright. */
export function KeywordMarker({ keyword, diamond }: { keyword: Keyword; diamond: boolean }) {
  return (
    <span data-marker-shape={diamond ? "diamond" : "circle"} className="relative block aspect-square h-full max-w-full text-white">
      <svg viewBox="0 0 32 32" className="absolute inset-0 h-full w-full" aria-hidden="true">
        {diamond
          ? <path d="M16 1 31 16 16 31 1 16Z" fill="#080f20" stroke="#f6c453" strokeWidth="2" />
          : <MarkerCircle />}
      </svg>
      <span className="absolute inset-[16%] flex items-center justify-center text-[0.68em]">
        <KeywordIcon keyword={keyword} />
      </span>
    </span>
  );
}

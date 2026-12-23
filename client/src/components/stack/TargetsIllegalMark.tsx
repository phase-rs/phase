import { useTranslation } from "react-i18next";

const MARK_MAX_FONT_PX = 11;
const MARK_NARROW_FONT_PX = 9;
// The English pill is 130px wide at 11px plus the 12px margin; narrower cards
// wrap their text at 9px. The narrowest stack card is 112px wide.
const MARK_WIDE_CARD_MIN_WIDTH_PX = 142;

interface MarkMetrics {
  fontPx: number;
  padYPx: number;
  padXPx: number;
  gapPx: number;
  glyphPx: number;
}

function markMetrics(cardSize?: { width: number; height: number }): MarkMetrics {
  const fontPx = cardSize && cardSize.width < MARK_WIDE_CARD_MIN_WIDTH_PX
    ? MARK_NARROW_FONT_PX
    : MARK_MAX_FONT_PX;
  const scale = fontPx / MARK_MAX_FONT_PX;
  return {
    fontPx,
    padYPx: Math.round(8 * scale),
    padXPx: Math.round(10 * scale),
    gapPx: Math.round(4 * scale),
    glyphPx: Math.round(18 * scale),
  };
}

/**
 * The "All targets illegal" pill, centred on its box. Presentational only: the
 * stack entry and the notice layer decide when it shows and how it arrives.
 */
export function TargetsIllegalMark({ outline = false, cardSize }: {
  outline?: boolean;
  cardSize?: { width: number; height: number };
}) {
  const { t } = useTranslation("game");
  const { fontPx, padYPx, padXPx, gapPx, glyphPx } = markMetrics(cardSize);
  return (
    <div
      aria-hidden="true"
      className={`pointer-events-none absolute inset-0 flex items-center justify-center${outline ? " rounded-[8px] border border-[rgba(255,255,255,0.55)]" : ""}`}
    >
      <div
        className="flex min-w-0 max-w-[calc(100%-12px)] flex-col items-center rounded-[10px] border border-[rgba(255,255,255,0.22)] bg-[rgba(10,12,16,0.88)] text-center font-semibold leading-[1.2] text-[#f5f5f5]"
        style={{
          fontSize: fontPx,
          padding: `${padYPx}px ${padXPx}px`,
          gap: gapPx,
        }}
      >
        <svg
          aria-hidden="true"
          viewBox="0 0 24 24"
          width={glyphPx}
          height={glyphPx}
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          style={{ width: glyphPx, height: glyphPx }}
        >
          <circle cx="12" cy="12" r="6.5" />
          <path d="M12 1.5v4M12 18.5v4M1.5 12h4M18.5 12h4" />
          <path d="M4.5 4.5l15 15" />
        </svg>
        <span className="block max-w-full whitespace-normal break-words">{t("stack.allTargetsIllegal")}</span>
      </div>
    </div>
  );
}

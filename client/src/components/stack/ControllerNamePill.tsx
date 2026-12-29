import {
  stackNameTagFontPx,
  stackNameTagPadXPx,
  stackNameTagPillHeightPx,
  STACK_TIGHT_NAME_MIN_CARD_WIDTH_PX,
  STACK_TIGHT_PAD_X_PX,
} from "./stackLayout.ts";

/**
 * The controller's seat-coloured name pill on a stack card. Shared by the real
 * stack entry and the held copy that stands in its slot, so the two can never
 * drift: the pill is the same span with the same person glyph, classes and
 * card-scaled style in both places.
 */
export function ControllerNamePill({ cardSize, seatColor, name, tight = false }: {
  cardSize: { width: number; height: number };
  seatColor: string;
  name: string;
  /** In a crowded row: less padding, and on the narrowest cards the glyph alone, in the seat's colour. */
  tight?: boolean;
}) {
  const pillHeight = stackNameTagPillHeightPx(cardSize.height);
  const fontPx = stackNameTagFontPx(cardSize.height);
  const glyphOnly = tight && cardSize.width < STACK_TIGHT_NAME_MIN_CARD_WIDTH_PX;
  return (
    <span
      data-testid="stack-controller-name-pill"
      className="block max-w-full truncate rounded-full text-center font-bold text-black shadow group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white"
      style={{
        height: pillHeight,
        minWidth: pillHeight,
        paddingInline: tight ? STACK_TIGHT_PAD_X_PX : stackNameTagPadXPx(cardSize.height),
        fontSize: fontPx,
        lineHeight: `${pillHeight}px`,
        backgroundColor: seatColor,
      }}
    >
      {/* A small person glyph marks the pill as the player who controls the entry, not a target. */}
      <svg
        aria-hidden="true"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.5"
        strokeLinecap="round"
        strokeLinejoin="round"
        className={glyphOnly ? "inline-block" : "mr-0.5 inline-block"}
        style={{ width: fontPx, height: fontPx, verticalAlign: "-0.12em" }}
      >
        <path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2" />
        <circle cx="12" cy="7" r="4" />
      </svg>
      {!glyphOnly && name}
    </span>
  );
}

import type { CappedTrack, GridBands } from "../../stores/preferencesStore.ts";
import type { HandDemand } from "../hand/handFanPresentation.ts";

export interface Size { width: number; height: number }
export interface LayoutRect extends Size { x: number; y: number }
export interface GameLayoutInputs extends Size {
  bands: GridBands;
  split: boolean;
  compact: boolean;
  mobile: boolean;
  portrait: boolean;
  scale: number;
  railScale: number;
  railHeight: number;
  piles: Size;
  barHeight: number;
  hand: HandDemand;
  heldReach: number;
  stackWidth: number;
  stackSide: "left" | "right";
  previousSideDock?: boolean;
}

export interface LayoutPlan {
  battlefield: LayoutRect;
  hand: LayoutRect;
  rail: LayoutRect;
  stack: LayoutRect;
  sideDock: boolean;
  railScale: number;
  railInline: number;
  railRunway: number;
  railScroll: boolean;
  fanAnchor: number;
  fanReach: number;
  fanWidth: number;
  bandHeight: number;
  gridTemplateColumns: string;
  gridTemplateRows: string;
}

/** Everything is relative to the safe, in-flow game column (after the log,
 * banners and edit toolbar). Width decisions never depend on measured heights:
 * moving the rail to a side track cannot change its wrapping or the fan width. */
export function resolveGameLayout(input: GameLayoutInputs): LayoutPlan {
  const { width, height, scale, mobile, compact, hand, piles, stackWidth, stackSide } = input;
  const portrait = mobile && input.portrait;
  const gap = compact ? 6 : 12;
  const bar = input.barHeight ? input.barHeight + 6 : 0;
  const cornerZoom = 1 + (scale - 1) * 0.6;
  const railInline = portrait ? Math.max(0, width - 2 * gap)
    : (mobile ? 270 : width < 1120 ? 200 : 344) * cornerZoom;
  // Leave the narrowest complete bar (265 HUD px) and the actual pile cluster.
  const spare = width - piles.width - (bar ? 265 * scale : 160) - 2 * gap - 8;
  const railScale = Math.min(input.railScale, portrait ? 1 : Math.max(1, spare / railInline));
  const railWidth = portrait ? width : Math.min(width, Math.ceil(railInline * railScale) + 2 * gap);
  const naturalHeight = Math.ceil(input.railHeight * railScale) + 2 * gap;
  const maxHeight = portrait ? Math.floor(height * 0.4)
    : stackWidth && stackSide === "right" ? Math.max(0, height - 136) : height;
  const railHeight = Math.min(naturalHeight, maxHeight);
  const railBelow = portrait ? railHeight : 0;
  const handWidth = width - (portrait ? 0 : railWidth);
  const fanWidth = Math.max(0, handWidth - piles.width - 16);

  // The anchor is independent of the live band: growing it opens space *above*
  // the hand. The reach additionally includes tilt, lift and departing cards.
  const ribbon = Math.min(height * (mobile && compact ? 0.26 : 0.18), 150 * scale);
  const fanAnchor = Math.ceil(bar + (portrait ? hand.cardHeight + 52
    : bar ? Math.min(ribbon + hand.cardHeight / 4, hand.cardHeight + 48) : ribbon));
  const fanReach = Math.max(hand.organizer ? fanAnchor + 10 : 0,
    hand.cardHeight ? fanAnchor + hand.reach + 4 : 0);
  const handFloor = Math.max(bar, piles.height, fanReach, input.heldReach);
  const track = (band: CappedTrack, available: number) => Math.min(
    available * band.pct / 100, compact ? Infinity : band.pxCap * scale,
  );
  // A short rail shares the bottom band. A tall one costs less board space
  // beside it. Keep a small dead band so rounding cannot flip the choice.
  const shared = Math.max(handFloor, track(input.bands.bottom, height));
  const sideDock = !portrait && (mobile || compact || railHeight > shared + (input.previousSideDock ? 8 : 24));
  const rightDock = sideDock ? railWidth : 0;
  const stackOnRight = stackSide === "right";
  const stackSharesRail = stackOnRight && sideDock;
  // Keep the stack header and its two 44px buttons intact. On a portrait
  // phone the same scrollable panel takes a row rather than crushing the board.
  const stackBelow = stackWidth > 0 && width - rightDock < 320 + (stackSharesRail ? 0 : Math.min(200, stackWidth));
  const stackRow = stackBelow ? Math.min(160, Math.max(64, Math.floor((height - railBelow - handFloor) / 3))) : 0;
  const stackRoom = width - (stackSharesRail ? 0 : rightDock) - 320;
  const stackInline = stackBelow ? 0 : Math.max(0, Math.min(stackWidth, stackRoom, Math.max(200, Math.floor(width * 0.3))));
  const left = stackOnRight ? 0 : stackInline;
  const right = Math.max(rightDock, stackOnRight ? stackInline : 0);
  const bandHeight = Math.max(0, height - railBelow - stackRow);
  const bottom = Math.min(bandHeight, Math.max(handFloor, track(input.bands.bottom, bandHeight),
    sideDock || portrait ? 0 : railHeight));
  const top = input.split ? 0 : Math.min(track(input.bands.top, bandHeight), Math.max(0, bandHeight - bottom - 96));
  const boardHeight = bandHeight - bottom - top;
  const battlefield = { x: left, y: top, width: width - left - right, height: boardHeight };
  const rail = { x: width - railWidth, y: height - railHeight, width: railWidth, height: railHeight };
  const stack = stackBelow
    ? { x: 0, y: top + boardHeight, width: width - rightDock, height: stackRow }
    : { x: stackOnRight ? width - stackInline : 0, y: 0, width: stackInline,
        height: Math.min(top + boardHeight, stackSharesRail ? rail.y : height) };
  const railRunway = sideDock && (!stackSharesRail || !stackWidth) ? rail.y
    : portrait ? 0 : Math.max(0, rail.y - (height - bottom));
  return {
    battlefield, stack, rail, sideDock, railScale, railInline, railRunway,
    railScroll: naturalHeight > maxHeight,
    hand: { x: 0, y: height - bottom - railBelow, width: handWidth, height: bottom },
    fanAnchor, fanReach, fanWidth, bandHeight,
    gridTemplateColumns: `${left}px minmax(0,1fr) ${right}px`,
    gridTemplateRows: `${top}px minmax(0,1fr) ${stackRow}px ${bottom}px ${railBelow}px`,
  };
}

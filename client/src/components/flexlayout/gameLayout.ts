import type { GridBands } from "../../stores/preferencesStore.ts";
import type { HandDemand } from "../hand/handFanPresentation.ts";
import { MINI_CARD_H, ROW_GAP_PX } from "../board/boardSizing.ts";
import { STACK_MIN_DOCK_PX } from "../stack/stackLayout.ts";
import { bandPixels, type BandLimits } from "./gridBandMath.ts";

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
  /** Transform-free CSS dimensions. The requested box scale may yield to the fan. */
  piles: Size;
  pileScale: number;
  barHeight: number;
  /** How far the docked bar plate's top stands above the hand row's bottom. */
  barRise?: number;
  hand: HandDemand;
  heldReach: number;
  stackWidth: number;
  stackSide: "left" | "right";
  previousSideDock?: boolean;
  /** Whether the action rail sits at its dock (the default) rather than
   *  dragged elsewhere. Only the dock reserves hand/battlefield space; a
   *  floated rail may overlap the hand instead (Howard's rule). Absent ⇒
   *  docked, so callers and fixtures that predate dragging are unaffected. */
  railDocked?: boolean;
  railOffset?: { dx: number; dy: number };
  /** The true window height, for `fanAnchor`'s viewport-relative vertical
   *  reservation - not a share of the already-log-narrowed game column.
   *  Absent ⇒ `height`, so fixtures that predate this are unaffected. */
  viewportHeight?: number;
  viewportWidth?: number;
  /** Unconstrained card height inherited by the desktop hand anchor. */
  referenceCardHeight?: number;
  /** Extra landscape clearance beyond the safe inset already paid by the grid. */
  gestureInset?: number;
}

export interface LayoutPlan {
  battlefield: LayoutRect;
  hand: LayoutRect;
  rail: LayoutRect;
  stack: LayoutRect;
  sideDock: boolean;
  railDocked: boolean;
  portrait: boolean;
  railScale: number;
  railInline: number;
  dockedRailWidth: number;
  railRunway: number;
  railScroll: boolean;
  fanAnchor: number;
  fanLift: number;
  fanReach: number;
  localClearance: number;
  fanWidth: number;
  fanInset: number;
  fanLeft: number;
  fanRight: number;
  profileWidth?: number;
  barLeft: number;
  barRight: number;
  fanTightening: number;
  pileWidth: number;
  pileScale: number;
  bandHeight: number;
  frameHeight: number;
  frameScroll: boolean;
  bandLimits: Record<keyof GridBands, BandLimits>;
  gridTemplateColumns: string;
  gridTemplateRows: string;
}

const MIN_FAN_WIDTH = 128;
const FAN_GUTTER = 16;
/** A 3px playable outline and 8px clear above the resting peeking hand. */
const HAND_CLEAR_PX = 11;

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
  const viewportHeight = input.viewportHeight ?? height;
  const requestedPileWidth = Math.ceil(piles.width * input.pileScale);
  const spare = width - requestedPileWidth - (bar ? 265 * scale : 160) - 2 * gap - 8;
  // Preserve a usable ribbon and the piles at their minimum preference
  // before granting the rail any space. Portrait has a separate rail row.
  // The bar shares the fan's slot, with 8px of trailing padding. Reserve
  // the larger minimum before spending space on either scaled corner.
  const centreMinimum = Math.max(MIN_FAN_WIDTH + FAN_GUTTER, bar ? Math.ceil(265 * scale) + 8 : 0);
  const railRoom = width - centreMinimum - Math.ceil(piles.width / 2) - 2 * gap;
  const railScale = Math.min(input.railScale, portrait ? 1
    : Math.min(Math.max(1, spare / railInline), Math.max(0.5, railRoom / railInline)));
  const railWidth = portrait ? width : Math.ceil(railInline * railScale) + 2 * gap;
  // The rail's own rect (below) always sits at this dock slot - dragging it
  // elsewhere is a visual transform on top, not a change of its home. Only
  // the space reserved AWAY from the hand/battlefield depends on whether it
  // is actually there right now.
  const railDocked = input.railDocked ?? true;
  // If even half-size piles and the minimum fan cannot share this
  // landscape row, use the existing scrollable row below the hand.
  const belowHand = portrait || (mobile && width - railWidth < centreMinimum + Math.ceil(piles.width / 2));
  const dockedRailWidth = railDocked && !belowHand ? railWidth : 0;
  const handWidth = width - dockedRailWidth;
  const pileWidth = Math.min(requestedPileWidth, Math.max(0, handWidth - centreMinimum));
  const pileScale = pileWidth < requestedPileWidth ? pileWidth / piles.width : input.pileScale;
  const pileHeight = Math.ceil(piles.height * pileScale);
  // This is a budget, not a card size: the hand's own CSS (handFanPresentation.ts,
  // index.css's `--hand-fan-width-budget` consumer) decides how many cards fit
  // and how wide each one renders within it. The resolver's only job is to say
  // how much width is actually free beside the real, measured pile cluster -
  // never a synthetic reservation standing in for it (2026-12-14, live-card-zoom
  // coordination: "resolver should supply a correct width budget... and stay
  // out of the way").
  const naturalHeight = Math.ceil(input.railHeight * railScale) + 2 * gap;
  const stackOnRight = stackSide === "right";
  // Two seats need a creature and a support track each, plus the combat
  // divider. The split band leaves 40% for the local seat. A short log-open
  // column scrolls this minimum instead of clipping both rows into the HUD.
  const fieldHeight = (seat: number) => (input.split ? Math.ceil(seat / 0.4) : 2 * seat) + 10;
  const fieldMinimum = fieldHeight(2 * MINI_CARD_H);
  // When the frame has to scroll anyway, keep the opponent piles (53px)
  // above the first seat. Otherwise preserve the compact band's saved size.
  const topMin = !input.split && mobile && compact && height < fieldMinimum + pileHeight + 53 ? 53 : 0;
  const columnFloor = fieldMinimum + topMin + pileHeight;
  const maxHeight = Math.max(44 + 2 * gap, portrait ? Math.floor(height * 0.4)
    : Math.max(height, columnFloor) - (stackWidth && stackOnRight ? STACK_MIN_DOCK_PX : 0));
  const railHeight = Math.min(naturalHeight, maxHeight);
  // A detached rail no longer claims a track in either orientation.
  const railBelow = belowHand && railDocked ? railHeight : 0;

  // Ported verbatim from main's index.css `--game-player-row-height` (the fan's
  // vertical anchor): 405 (desktop/landscape) or 1008 (`width<64rem` portrait).
  // Never a function of the hand's own measured card size - the resolver owns
  // the row's height, and the hand's cards fit inside whatever it grants (the
  // opposite direction would let the fan re-inflate the space it is given, the
  // bug this replaces). `bar`'s own reservation lives in `handFloor` below, not
  // here, matching main's separate `--player-bar-clearance`.
  const fanAnchor = portrait ? Math.ceil(Math.min(viewportHeight * 0.24, 190))
    : Math.min(viewportHeight * 0.18, 150 * scale);
  // Match the slim bar's resting reveal. Only the origin moves; the
  // measured card cannot increase the height used to size itself.
  // A hand that reports its own peek already stands its cards above the bar,
  // so it takes the plate's real top as its origin with no further reveal: a
  // thinner bar lets the hand sit lower.
  const peek = hand.count ? hand.peekHeight : undefined;
  const fanLift = bar
    ? (hand.peekHeight === undefined ? 54 * scale + 6 + (input.referenceCardHeight || hand.cardHeight) / 4
      : input.barRise || 54 * scale + 6)
    : mobile && !portrait && hand.count ? input.gestureInset ?? 0 : 0;
  // The resting peeking hand never covers the field: the bottom band holds its
  // painted top, the playable outline's width and a little clear space.
  const handClear = peek === undefined ? 0 : fanLift + peek + HAND_CLEAR_PX;
  // A floating rail gives up its dock. If it still covers the right end
  // of the fan, keep the cards to its left without narrowing the bar.
  const offset = input.railOffset;
  const freeWidth = handWidth - pileWidth - FAN_GUTTER;
  const fanInset = !railDocked && bar && offset && offset.dy > -fanAnchor - bar && offset.dx > -width / 2
    ? Math.max(0, Math.min(railWidth - offset.dx, freeWidth - MIN_FAN_WIDTH)) : 0;
  // Preserve the desktop's three-pile composition even while some piles
  // are empty. Its preferred size is independent of the measured safe slot.
  const vw = input.viewportWidth ?? width;
  const pileFace = Math.max(Math.min(70, Math.max(45, vw * 0.045)), Math.min(viewportHeight * 0.0648, vw * 0.0365));
  const preferredLeft = (3 * pileFace + 40) * input.pileScale;
  const preferredRight = railInline / cornerZoom + 16;
  const profileWidth = bar ? Math.max(192, width - preferredLeft - preferredRight - FAN_GUTTER) : undefined;
  // Main centers the hand against the rail before automatic screen scaling.
  // Restore that center inside the actual slot. The extra chrome affects
  // spacing only if the fan reaches it, never the player's saved offset.
  const naturalGrowth = Math.ceil(railInline) - railInline / cornerZoom;
  // Move the intact fan left with a nearby detached rail before tightening
  // spacing. The painted rail starts one gap inside its track.
  const end = Math.max(preferredRight, dockedRailWidth + fanInset - gap + 4);
  const extra = end - preferredRight;
  const growth = bar && railDocked ? Math.min(naturalGrowth, extra) : 0;
  const fanRight = bar ? Math.min(end - dockedRailWidth, freeWidth - MIN_FAN_WIDTH) : fanInset;
  // Balance automatic growth on the left. Only a manual extension past
  // that allowance pushes the hand away from the rail.
  const shift = growth - (extra - growth);
  const fanLeft = bar ? Math.max(pileWidth, Math.min(preferredLeft + shift,
    handWidth - fanRight - MIN_FAN_WIDTH - FAN_GUTTER)) : pileWidth;
  const barLeft = bar ? Math.max(pileWidth, Math.min(preferredLeft + growth, handWidth - centreMinimum)) : pileWidth;
  const barRight = bar && !railDocked ? Math.min(preferredRight + 8, handWidth - barLeft - centreMinimum + 8) : 0;
  // A peeking hand's larger cards reach this budget, so it has to be the room
  // the row really has between both side reservations, or flex squeezes them.
  const insideReservations = railScale > 1 || growth > 0 || hand.peekHeight !== undefined;
  const fanWidth = Math.max(MIN_FAN_WIDTH, Math.min(freeWidth - fanInset,
    insideReservations ? handWidth - fanLeft - fanRight - FAN_GUTTER : Infinity));
  const fanReach = Math.max(handClear, fanLift + Math.max(hand.organizer ? fanAnchor + 10 - (bar ? 32 : 0) : 0,
    peek === undefined && hand.cardHeight ? fanAnchor + hand.reach + 4 : 0));
  // Keep the combat line and the opponents on their saved tracks. Spend
  // space inside the local seat first, leaving one creature and one support
  // row. Only the excess needs to move the whole battlefield.
  const reach = Math.max(fanReach, input.heldReach);
  const localRoom = bar && !stackWidth
    ? Math.max(0, (height - reach - (input.split ? 0 : bandPixels(input.bands.top, height, scale, compact)) - 10)
      * (input.split ? 0.4 : 0.5) - 2 * MINI_CARD_H - ROW_GAP_PX)
    : 0;
  const handFloor = Math.max(bar, pileHeight, reach - localRoom, handClear);
  // A short rail shares the bottom band. A tall one costs less board space
  // beside it. Keep a small dead band so rounding cannot flip the choice.
  const shared = Math.max(handFloor, reach, bandPixels(input.bands.bottom, height, scale, compact));
  const sideDock = !belowHand && (mobile || compact || railHeight > shared + (input.previousSideDock ? 8 : 24));
  const rightDock = sideDock ? dockedRailWidth : 0;
  // Sharing the rail's side track is a real conflict only while the rail is
  // actually sitting there. Detached, there is no shared track to avoid, so
  // the narrow-stack fallback below must still be able to engage (Astra
  // R3-F1, 2026-12-14: with this left gated on sideDock alone, a detached
  // rail kept forcing stackBelow off and could collapse stackRoom to 0).
  const stackMinimum = Math.min(200, stackWidth);
  const stackSharesRail = stackOnRight && sideDock && railDocked &&
    Math.max(rightDock, width - 320) >= stackMinimum;
  // A short landscape phone can put the stack directly above the rail
  // without losing another column, even when the field is narrower than 320.
  const stackBelow = stackWidth > 0 && !stackSharesRail
    && (width - rightDock < 320 + stackMinimum || (!stackOnRight && height - handFloor < STACK_MIN_DOCK_PX + 60));
  // If even the fallback row cannot fit the header beside the rail,
  // give it its own level above both the hand and the action panel.
  const stackAboveRail = stackBelow && width - rightDock < stackMinimum;
  // Keep the compact row before spending spare portrait height on the pile.
  // Beyond that, reserve a creature, support and HUD with gaps in each seat,
  // plus the focused opponent's top band. Only the hard floor forces scroll.
  const stackBudget = height - railBelow - handFloor;
  let stackRow = 0;
  if (stackBelow) {
    if (portrait) {
      const compactRow = Math.min(160, stackBudget - fieldMinimum - topMin);
      const bandsHeight = height - railBelow - 160;
      const header = input.split ? 0 : bandPixels(input.bands.top, bandsHeight, scale, compact);
      const readingFloor = fieldHeight(3 * MINI_CARD_H + 2 * ROW_GAP_PX);
      const spare = bandsHeight - Math.max(handFloor, bandPixels(input.bands.bottom, bandsHeight, scale, compact))
        - header - readingFloor;
      stackRow = Math.max(STACK_MIN_DOCK_PX, compactRow + Math.min(160, Math.max(0, Math.floor(spare))));
    } else {
      stackRow = Math.max(STACK_MIN_DOCK_PX, Math.min(160, Math.floor(stackBudget / 3)));
    }
  }
  const stackRoom = stackSharesRail ? Math.max(rightDock, width - 320) : width - rightDock - 320;
  const stackInline = stackBelow ? 0 : Math.max(0, Math.min(stackWidth, stackRoom, Math.max(200, Math.floor(width * 0.3))));
  const left = stackOnRight ? 0 : stackInline;
  // Never the rail here: main never narrows the board above it, only its own
  // bottom-right corner (rail.y to the frame's bottom) - `--corner-hand-reserve`
  // (GamePage.tsx) already reserves that corner for the hand alone. Folding
  // `rightDock` into the whole-height grid column (as this did before) shorted
  // every row, including the middle row well above the rail's real footprint
  // (2026-12-14, column-width trace: 814px vs main's 1038-1046px at 1366x1024).
  const right = stackOnRight ? stackInline : 0;

  // Neither saved bands nor intrinsic chrome may eat the field. When the log
  // or toolbar leaves less than the functional minima, scroll the independent
  // outer viewport, not a zero-height field or a header-only stack.
  const bottomMin = Math.max(handFloor, !railDocked || (sideDock && !stackAboveRail) || belowHand || (bar && !stackWidth) ? 0 : railHeight);
  const frameHeight = Math.max(height, railBelow + stackRow + bottomMin + fieldMinimum + topMin,
    railHeight + (stackSharesRail && stackWidth ? STACK_MIN_DOCK_PX : 0));
  const available = frameHeight - railBelow - stackRow;
  // Resolve saved percentages against the same compact stack used to
  // compute spare space above. Expanding into that spare space must not
  // change the basis of the drag that created it.
  const bandHeight = portrait ? available + Math.max(0, stackRow - 160) : available;
  const bottomMax = available - fieldMinimum - topMin;
  const bottom = Math.min(bottomMax, Math.max(bottomMin, bandPixels(input.bands.bottom, bandHeight, scale, compact)));
  const localClearance = Math.max(0, reach - bottom);
  const topMax = Math.max(topMin, available - fieldMinimum - bottom);
  // Banners already take their own space above the measured frame.
  const top = input.split ? 0 : Math.max(topMin, Math.min(bandPixels(input.bands.top, bandHeight, scale, compact), topMax));
  const boardHeight = available - bottom - top;
  const battlefield = { x: left, y: top, width: width - left - right, height: boardHeight };
  const rail = { x: width - railWidth, y: frameHeight - railHeight, width: railWidth, height: railHeight };
  const stack = stackBelow
    ? { x: 0, y: top + boardHeight, width: stackAboveRail ? width : width - rightDock, height: stackRow }
    : { x: stackOnRight ? width - stackInline : 0, y: 0, width: stackInline,
        height: Math.min(top + boardHeight, stackSharesRail ? rail.y : frameHeight) };
  const railRunway = sideDock && !stackAboveRail && (!stackSharesRail || !stackWidth) ? rail.y
    : belowHand ? 0 : Math.max(0, rail.y - (frameHeight - bottom));
  return {
    battlefield, stack, rail, sideDock, railDocked, portrait, railScale, railInline, dockedRailWidth, railRunway, frameHeight,
    frameScroll: frameHeight > height,
    bandLimits: { top: { min: topMin, max: topMax, compact }, bottom: { min: bottomMin, max: bottomMax, compact } },
    railScroll: naturalHeight > maxHeight,
    hand: { x: 0, y: frameHeight - bottom - railBelow, width: handWidth, height: bottom },
    fanAnchor, fanLift, fanReach, localClearance, fanWidth, fanInset, fanLeft, fanRight, profileWidth, barLeft, barRight, pileWidth, pileScale, bandHeight,
    // Extra corner chrome above 1080p should cost spacing before card size.
    fanTightening: portrait ? 0 : (railInline - railInline / cornerZoom) * railScale,
    gridTemplateColumns: `${left}px minmax(0,1fr) ${right}px`,
    gridTemplateRows: `${top}px minmax(0,1fr) ${stackRow}px ${bottom}px ${railBelow}px`,
  };
}

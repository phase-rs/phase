import { Component, useRef } from "react";
import type { HTMLAttributes, ReactNode, RefObject } from "react";
import { useIsPresent } from "framer-motion";

import { GAME_Z } from "../../constants/ui.ts";

type SurfaceHandlers = Pick<
  HTMLAttributes<HTMLDivElement>,
  "onPointerEnter" | "onPointerMove" | "onPointerDown" | "onPointerLeave" | "onMouseEnter" | "onMouseLeave"
>;

/** The size a card reads from the hand, which changes with the number of cards. */
const HAND_SIZE = ["--hand-card-w", "--hand-card-h"];

/** Where a card stands and how large it is, for a card taken out of the row. Counted from the row's
 *  centre and the edge that stays when it changes size: the lower one over the docked bar, else the upper one. */
function placeOutsideRow(layer: HTMLElement | null, slimBar: boolean): Record<string, string> | null {
  // The wide layout's wrapper has no box of its own: the card's, with its margin, stands in.
  const box = slimBar ? layer : layer?.firstElementChild;
  if (!(box instanceof HTMLElement) || !(box.offsetParent instanceof HTMLElement)) return null;
  const { offsetParent: row, offsetLeft, offsetTop, offsetWidth, offsetHeight } = box;
  const style = getComputedStyle(box);
  const margin = slimBar ? 0 : Number.parseFloat(style.marginLeft) || 0;
  return {
    display: "block",
    position: "absolute",
    left: `calc(50% + ${offsetLeft - margin - row.clientWidth / 2}px)`,
    ...(slimBar ? { bottom: `${row.clientHeight - offsetTop - offsetHeight}px` } : { top: `${offsetTop}px` }),
    // A card lifted by touch has no width in the row until its play is through: it then fades at its own.
    width: offsetWidth > 0 ? `${offsetWidth + margin}px` : "max-content",
    height: `${offsetHeight}px`,
    ...Object.fromEntries(HAND_SIZE.map((name) => [name, style.getPropertyValue(name)])),
  };
}

/** Without one there is no gap to close, and the leaving cards keep the row at its height until they have faded. */
function hasStayingNeighbour(layer: HTMLElement | null): boolean {
  return Array.from(layer?.parentElement?.children ?? [])
    .some((next) => !next.hasAttribute("inert") && next.querySelector("[data-hand-card], [data-zone-fan-card], [data-fan-edge]") !== null);
}

/** Takes a leaving card out of the row in the commit that lets it go. Only a class can still see it in place
 *  there, after the render and before the row changes. */
class LeavesRowAtOnce extends Component<{ layer: RefObject<HTMLDivElement | null>; present: boolean; slimBar: boolean; children: ReactNode }> {
  private set: string[] = [];
  private outside = false;

  // Motion renders a leaving card again with every change of the hand, so one that stayed in the row
  // for lack of a neighbour steps out when a neighbour comes back.
  getSnapshotBeforeUpdate(before: { slimBar: boolean }) {
    return this.props.present || this.outside ? null : placeOutsideRow(this.props.layer.current, before.slimBar);
  }

  componentDidUpdate(_before: unknown, _state: unknown, place: Record<string, string> | null) {
    const style = this.props.layer.current?.style;
    if (!style) return;
    if (this.props.present) {
      for (const name of this.set) style.removeProperty(name);
      this.set = [];
      this.outside = false;
    } else if (place) {
      this.outside = hasStayingNeighbour(this.props.layer.current);
      this.set = this.outside ? Object.keys(place) : HAND_SIZE;
      for (const name of this.set) style.setProperty(name, place[name]);
    }
  }

  render() { return this.props.children; }
}

/** Clip in row coordinates, outside the card's tilt and drag transforms.
 *  Each card owns its layer so the active ones can still rise above the bar.
 *  The slim layer is also the hover surface for the card and its hold patch:
 *  both are DOM descendants, so a pointer on either stays inside the layer
 *  without an invisible hit pad over the neighbour.
 *
 *  The wrapper is rendered in both modes: it is the node a live press is
 *  captured to, so a `slimBar` flip must reuse it. Returning the children bare
 *  in the wide layout unmounts and remounts the card subtree, stranding a drag
 *  or hold on a detached node. `contents` keeps the wrapper out of layout. */
export function HandFanCardLayer({ slimBar, active, zIndex, surfaceHandlers, children }: {
  slimBar: boolean;
  active: boolean;
  zIndex: number;
  surfaceHandlers?: SurfaceHandlers;
  children: ReactNode;
}) {
  // Motion shows a leaving card until it has faded. It gives up its place in the row at once, so the
  // others close the gap while they turn, and fades where it stood. Nothing can be pressed on it any more:
  // it lies over the cards that take its place.
  const present = useIsPresent();
  const layer = useRef<HTMLDivElement>(null);
  const content = <LeavesRowAtOnce layer={layer} present={present} slimBar={slimBar}>{children}</LeavesRowAtOnce>;
  if (!slimBar) return <div ref={layer} className="contents" inert={!present} data-hand-leaving={present ? undefined : ""}>{content}</div>;
  return (
    <div
      ref={layer}
      className="relative pointer-events-none"
      inert={!present}
      data-hand-leaving={present ? undefined : ""}
      data-hand-peek={active ? "active" : "resting"}
      // A carried card: the band's clip lets go while it is up (index.css), so its layer can rise above the bar.
      data-hand-carried={zIndex >= GAME_Z.handDrag ? "" : undefined}
      style={{ zIndex }}
      {...surfaceHandlers}
    >
      {content}
    </div>
  );
}

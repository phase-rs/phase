/** Combat and target marks are display-only: callers supply engine/prompt membership. */

/** Dashed orange: this creature may be declared as an attacker now. */
export const ATTACK_MARK =
  "outline-2 outline-dashed outline-offset-2 outline-orange-400 shadow-[0_0_0_2px_rgba(0,0,0,0.7),0_0_14px_4px_rgba(251,146,60,0.45)]";

/** Solid orange: this creature is a selected or committed attacker. */
export const ATTACK_RING =
  "ring-2 ring-orange-400 shadow-[0_0_12px_3px_rgba(251,146,60,0.7)]";

/** Dashed sky: this creature may be declared as a blocker now. */
export const BLOCK_MARK =
  "outline-2 outline-dashed outline-offset-2 outline-sky-400 shadow-[0_0_0_2px_rgba(0,0,0,0.7),0_0_14px_4px_rgba(56,189,248,0.45)]";

/** Solid sky: this creature is a picked or committed blocker. */
export const BLOCK_RING =
  "ring-2 ring-sky-400 shadow-[0_0_12px_3px_rgba(56,189,248,0.7)]";

/**
 * Solid lime ring and glow: this object is one of the current prompt's legal
 * targets. One mark everywhere: permanents, dialog cards, the graveyard and
 * exile piles and the cards in their viewer (and, by design, a library top with
 * an action available now: LIBRARY_TOP_PLAYABLE). Under keyboard focus its dark
 * outline turns white and grows to 4px, set 2px out, so Tab still shows which lit
 * control is focused, in forced colors too, where only the outline is drawn.
 */
export const TARGET_MARK =
  "outline outline-2 outline-black/80 focus-visible:outline-white focus-visible:outline-4 focus-visible:outline-offset-2 ring-4 ring-lime-300 shadow-[0_0_18px_6px_rgba(190,242,100,0.72),inset_0_0_18px_4px_rgba(190,242,100,0.22)]";

/**
 * TARGET_MARK at rest: the same ring and shadow list, fully transparent. With
 * TARGET_MARK_GLIDE the ring and glow fade in and out; entries in another inset
 * order would make the browser snap instead. No outline at rest, so a focused
 * pile keeps the browser's own focus ring; the thin dark outline therefore
 * comes and goes with the mark at once, while the ring and glow fade.
 */
export const TARGET_MARK_REST =
  "ring-4 ring-lime-300/0 shadow-[0_0_18px_6px_rgba(190,242,100,0),inset_0_0_18px_4px_rgba(190,242,100,0)]";

/**
 * Fades a pile's or library top's ring and glow in and out instead of snapping
 * (200ms). The outline's colour is left out: it would fade from the inherited
 * white when the outline appears.
 */
export const TARGET_MARK_GLIDE = "transition-[box-shadow,border-color] duration-200 ease-out";

// The library top keeps its own drop shadow (Tailwind's shadow-md values) at
// the head of both lists, so the resting top looks as before and the ring
// still glides. Written out in full: Tailwind only finds literal class names.

/**
 * The same lime ring on a library top with an action available now, such as
 * playing it (Future Sight, Courser of Kruphix) or plotting it (Fblthp, Lost on
 * the Range): the one zone where lime means an available action rather than a
 * legal target, chosen so the top reads like the rest of the zones.
 */
export const LIBRARY_TOP_PLAYABLE =
  "border-lime-300 outline outline-2 outline-black/80 focus-visible:outline-white focus-visible:outline-4 focus-visible:outline-offset-2 ring-4 ring-lime-300 shadow-[0_4px_6px_-1px_rgb(0_0_0/0.1),0_2px_4px_-2px_rgb(0_0_0/0.1),0_0_18px_6px_rgba(190,242,100,0.72),inset_0_0_18px_4px_rgba(190,242,100,0.22)]";

/** LIBRARY_TOP_PLAYABLE at rest: the drop shadow alone, the ring transparent, no outline. */
export const LIBRARY_TOP_REST =
  "ring-4 ring-lime-300/0 shadow-[0_4px_6px_-1px_rgb(0_0_0/0.1),0_2px_4px_-2px_rgb(0_0_0/0.1),0_0_18px_6px_rgba(190,242,100,0),inset_0_0_18px_4px_rgba(190,242,100,0)]";

import { describe, expect, it } from "vitest";

import { LIBRARY_TOP_PLAYABLE, LIBRARY_TOP_REST, TARGET_MARK, TARGET_MARK_GLIDE, TARGET_MARK_REST } from "../boardAffordance.ts";

/** The entries of the `shadow-[...]` class in a class string (commas inside colours are kept). */
function shadows(value: string): string[] {
  const list = /shadow-\[([^\]]*)\]/.exec(value);
  if (!list) throw new Error(`no shadow in ${value}`);
  return list[1].split(/,(?![^(]*\))/);
}
/** An entry with its colour blanked: offsets, blur, spread and inset must match for the browser to interpolate. */
const shape = (entry: string) => entry.replace(/rgba?\([^)]*\)/, "C");
const alpha = (entry: string) => Number(/[,/]\s*([\d.]+)\)$/.exec(entry)?.[1]);
const classes = (value: string) => value.split(" ");

describe("legal-target mark", () => {
  it("is the battlefield's solid lime ring with its outer and inner glow", () => {
    expect(classes(TARGET_MARK)).toEqual(expect.arrayContaining(["outline-black/80", "ring-4", "ring-lime-300"]));
    expect(shadows(TARGET_MARK).map(shape)).toEqual(["0_0_18px_6px_C", "inset_0_0_18px_4px_C"]);
    expect(shadows(TARGET_MARK).map(alpha)).toEqual([0.72, 0.22]);
  });

  it.each([
    ["a zone card or pile", TARGET_MARK],
    ["the library top", LIBRARY_TOP_PLAYABLE],
  ])("turns %s's dark outline white and thicker under keyboard focus, so Tab shows the focused lit control in forced colors too", (_where, lit) => {
    expect(classes(lit)).toEqual(expect.arrayContaining([
      "outline-2", "outline-black/80", "focus-visible:outline-white", "focus-visible:outline-4", "focus-visible:outline-offset-2",
    ]));
  });

  it.each([
    ["a zone card or pile", TARGET_MARK, TARGET_MARK_REST],
    ["the library top", LIBRARY_TOP_PLAYABLE, LIBRARY_TOP_REST],
  ])("rests on %s in the same shadow list with the lime made transparent, so it fades rather than snaps", (_where, lit, rest) => {
    expect(shadows(rest).map(shape)).toEqual(shadows(lit).map(shape));
    const lime = (entry: string) => entry.includes("190,242,100");
    expect(shadows(rest).filter(lime).map(alpha)).toEqual([0, 0]);
    expect(shadows(lit).filter(lime).map(alpha)).toEqual([0.72, 0.22]);
    expect(classes(rest)).toContain("ring-lime-300/0");
    expect(classes(rest)).not.toContain("ring-lime-300");
    // No outline at rest: a focused pile or library top keeps the browser's focus ring.
    expect(classes(rest).filter((name) => name.startsWith("outline"))).toEqual([]);
  });

  // These are main's shadow-md values (Tailwind 4); the test pins that both lists carry them, not Tailwind's own theme.
  it("puts the library top's drop shadow at the head of both library lists", () => {
    const drop = ["0_4px_6px_-1px_rgb(0_0_0/0.1)", "0_2px_4px_-2px_rgb(0_0_0/0.1)"];
    expect(shadows(LIBRARY_TOP_PLAYABLE).slice(0, 2)).toEqual(drop);
    expect(shadows(LIBRARY_TOP_REST).slice(0, 2)).toEqual(drop);
  });

  it("glides the ring and glow over 200ms, but not the outline's colour, which would fade from white", () => {
    expect(classes(TARGET_MARK_GLIDE)).toEqual(["transition-[box-shadow,border-color]", "duration-200", "ease-out"]);
  });
});

// The spring every permanent moves with. It lives on its own so that whatever must stay within its swing (row bounds, the attack step)
// reads the same numbers as the renderer, without pulling the renderer's types along.
export const PERMANENT_SPRING = { type: "spring", stiffness: 300, damping: 20, mass: 1 } as const;

/** How far past its target a spring starting at rest first swings, as a multiple of the distance. A spring damped critically or more
 * never passes it. */
export function springPeakMultiplier(spring: { stiffness: number; damping: number; mass: number }): number {
  const oscillation = 4 * spring.stiffness * spring.mass - spring.damping ** 2;
  return oscillation > 0 ? 1 + Math.exp(-Math.PI * spring.damping / Math.sqrt(oscillation)) : 1;
}

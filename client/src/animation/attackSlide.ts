/** How far an attacking creature steps toward the middle of the table. Compact
 *  height uses a shorter step so it stays inside its small creature row. */
export function attackSlidePx(isCompactHeight: boolean): number {
  return isCompactHeight ? 12 : 30;
}

/** Room a creature row keeps clear on the side facing the middle: the step plus
 *  what a tilted (tapped) card adds below or above its box. Without it an
 *  attacker covers the creatures across the table, its blocker included. */
export function attackRoomPx(isCompactHeight: boolean): number {
  return attackSlidePx(isCompactHeight) + (isCompactHeight ? 10 : 22);
}

/** The turn mark on a nameplate, for every seat. A solid seat colour hid the
 *  life total, so the plate takes a deep tint of that colour with an inset
 *  seat-colour edge, and its text stays light. The border is left alone: it
 *  carries the turn tone (rose for an opponent, emerald for your side). */
export function turnPlateStyle(seatColor: string) {
  return {
    backgroundColor: `color-mix(in srgb, ${seatColor} 22%, #06101c)`,
    color: "#f8fafc",
    boxShadow: `inset 0 0 0 1px ${seatColor}99, 0 0 10px ${seatColor}33`,
  };
}

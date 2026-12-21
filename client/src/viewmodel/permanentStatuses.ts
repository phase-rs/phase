import type { GameObject } from "../adapter/types";

/** The statuses a permanent can carry as a marker, in display order. */
export const PERMANENT_STATUS_ORDER = [
  "goaded", "suspected", "solved", "case", "phased", "ring", "unblockable", "paired", "level",
] as const;

export type PermanentStatusKey = (typeof PERMANENT_STATUS_ORDER)[number];

/**
 * Engine fields only. States the card already shows (tapped, face down,
 * transformed, summoning sickness, token/copy) get no second marker. The
 * ring-bearer and can't-be-blocked flags are engine-derived and passed in.
 */
export function permanentStatusKeys(
  object: GameObject,
  flags: { ringBearer?: boolean; cantBeBlocked?: boolean } = {},
): PermanentStatusKey[] {
  // CR 708.2: a face-down permanent has no characteristics, so it is neither a
  // Case nor a Class and shows neither marker, whatever the object retains.
  const hasPrintedState = !object.face_down;
  return PERMANENT_STATUS_ORDER.filter((key) => {
    switch (key) {
      case "goaded": return !!object.goaded_by?.length;
      case "suspected": return !!object.is_suspected;
      case "solved": return hasPrintedState && object.case_state?.is_solved === true;
      case "case": return hasPrintedState && object.case_state != null && !object.case_state.is_solved;
      case "phased": return object.phase_status?.status === "PhasedOut";
      case "ring": return flags.ringBearer;
      case "unblockable": return flags.cantBeBlocked;
      case "paired": return object.paired_with != null;
      case "level": return hasPrintedState && object.class_level != null;
    }
  });
}

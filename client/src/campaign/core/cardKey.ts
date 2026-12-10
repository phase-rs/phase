/** Identity of one printing: edition code + collector number (CR-agnostic bookkeeping). */
export function cardKey(setCode: string, collectorNumber: string): string {
  return `${setCode.toUpperCase()}:${collectorNumber}`;
}

/** Foil copies are tracked apart from non-foil ones of the same printing. */
export function foilKey(key: string): string {
  return `${key}:foil`;
}

export function isFoilKey(key: string): boolean {
  return key.endsWith(":foil");
}

/** The printing key with any foil suffix removed. */
export function baseKey(key: string): string {
  return isFoilKey(key) ? key.slice(0, -":foil".length) : key;
}

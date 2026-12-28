import type { GameObject, StackEntry, StackEntryDisplay } from "../../adapter/types.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";

/** The name a stack row shows its source under. */
export function stackEntrySourceName(
  entry: StackEntry, sourceObj: GameObject | undefined, details: StackEntryDisplay | undefined,
): string {
  // A trigger keeps the name its source had: the source can turn over while it waits.
  const triggerSourceName = entry.kind.type === "TriggeredAbility" ? entry.kind.data.source_name : undefined;
  return details?.source_name || triggerSourceName || sourceObj?.name || "";
}

/** Which card picture a stack row shows. Anything that must look like the row asks here. */
export function stackEntryPicture(
  sourceObj: GameObject | undefined, details: StackEntryDisplay | undefined, sourceName: string,
) {
  const imageProps = sourceObj ? objectImageProps(sourceObj, sourceName) : null;
  const ownerPrintedRef = details?.printed_ref ?? undefined;
  return {
    cardName: imageProps?.cardName ?? sourceName,
    faceIndex: imageProps?.faceIndex ?? 0,
    isToken: sourceObj?.display_source === "Token" || Boolean(details?.token_image_ref),
    tokenFilters: imageProps?.tokenFilters,
    tokenImageRef: sourceObj?.display_source === "Token" ? sourceObj.token_image_ref : details?.token_image_ref,
    oracleId: imageProps?.oracleId,
    faceName: imageProps?.faceName,
    // A present row owns both printing and identity; never borrow a stale live identity.
    ownerPrinting: details ? (ownerPrintedRef ? details.printing : undefined) : imageProps?.ownerPrinting,
    ownerPrintedRef,
  };
}

/**
 * Whether a batch of DOM changes only adds, removes or touches the corner buttons' fading pictures (`useCornerMotion`),
 * which are decoration: nothing that measures the board or the rail needs to look again for them.
 */
export function onlyFadingPictures(records: MutationRecord[]): boolean {
  const fading = (node: Node) => node instanceof Element && node.matches(".corner-action-fading");
  return records.every((record) => record.type === "childList"
    && ((record.target as Element).closest?.(".corner-action-fading") !== null
      || [...record.addedNodes, ...record.removedNodes].every(fading)));
}

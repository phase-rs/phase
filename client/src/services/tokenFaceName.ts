/** Catalog names use a Token suffix or the bare face name of a Role. */
export function tokenFaceMatches(printedName: string | undefined, rowName: string): boolean {
  const printed = printedName?.toLowerCase();
  const row = rowName.toLowerCase();
  return row !== "" && printed !== undefined && (
    printed === row || printed === row + " token" || row === printed + " role"
  );
}

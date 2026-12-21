/**
 * A canonical key for an inline style text: parsed declarations, ignored names dropped, values
 * whitespace-normalised, and the rest sorted, so an ignored declaration (present, changed,
 * removed, reordered or respaced) cannot change the key. Semicolons inside quotes or parentheses
 * do not end a declaration. Standard property names are lower-cased; custom properties (`--*`)
 * are case-sensitive.
 */
export function layoutStyleKey(style: string | null, ignored: readonly string[]): string {
  if (!style) return "";
  const ignoredNames = new Set(ignored.map((name) => (name.startsWith("--") ? name : name.toLowerCase())));
  const declarations: string[] = [];
  for (const text of splitDeclarations(style)) {
    const declaration = text.trim();
    if (!declaration) continue;
    const colon = declaration.indexOf(":");
    if (colon < 0) continue;
    const rawName = declaration.slice(0, colon).trim();
    if (!rawName) continue;
    const name = rawName.startsWith("--") ? rawName : rawName.toLowerCase();
    if (ignoredNames.has(name)) continue;
    const value = declaration.slice(colon + 1).trim().replace(/\s+/g, " ");
    declarations.push(`${name}:${value}`);
  }
  return declarations.sort().join(";");
}

/** Splits a style text at top-level `;`: parentheses (`url()`, `calc()`) and quoted strings keep theirs. */
function splitDeclarations(style: string): string[] {
  const parts: string[] = [];
  let start = 0;
  let depth = 0;
  let quote = "";
  for (let i = 0; i < style.length; i += 1) {
    const ch = style[i];
    if (quote) {
      if (ch === "\\") i += 1;
      else if (ch === quote) quote = "";
      continue;
    }
    if (ch === '"' || ch === "'") quote = ch;
    else if (ch === "(") depth += 1;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (ch === ";" && depth === 0) {
      parts.push(style.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(style.slice(start));
  return parts;
}

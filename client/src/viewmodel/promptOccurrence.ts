export function promptOccurrence(value: unknown): string | undefined {
  if (typeof value === "string" && value.trim() && new TextEncoder().encode(value).length <= 256) {
    return value;
  }
}

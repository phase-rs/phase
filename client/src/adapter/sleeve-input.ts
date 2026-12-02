const FIELDS = ["type", "pattern", "color"] as const;
const MAX_FIELD_LENGTH = 7;
const MAX_SERIALIZED_BYTES = 64;

/** Admit only the small public sleeve shape before a worker or WASM call. */
export function boundedSleeveInput(value: unknown) {
  if (value === null || typeof value !== "object") return;
  const prototype: unknown = Object.getPrototypeOf(value);
  if (prototype !== Object.prototype && prototype !== null) return;

  for (const key in value) {
    if (!FIELDS.some((field) => field === key)) return;
  }
  const read = (key: typeof FIELDS[number]): string | undefined => {
    const field: unknown = Object.getOwnPropertyDescriptor(value, key)?.value;
    if (typeof field === "string" && field.length <= MAX_FIELD_LENGTH && !/[^ -~]/.test(field)) return field;
  };
  const type = read("type");
  const pattern = read("pattern");
  const color = read("color");
  if (type === undefined || pattern === undefined || color === undefined) return;

  const sleeve = { type, pattern, color };
  // These strings are ASCII, so the serialized length is also the byte count.
  if (JSON.stringify(sleeve).length <= MAX_SERIALIZED_BYTES) return sleeve;
}

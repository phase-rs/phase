export const MAX_SHARE_BYTES = 300 * 1024;

export interface SleeveImageWire {
  mime: "image/jpeg";
  data: string;
}

export const MAX_SLEEVE_BASE64_LENGTH = 4 * Math.ceil(MAX_SHARE_BYTES / 3);
const MAX_SIDE = 1050;
const MAX_JPEG_MARKERS = 256;

export function isSleeveImageWire(value: unknown): value is SleeveImageWire {
  if (typeof value !== "object" || value === null || !("mime" in value) || !("data" in value)) return false;
  const { mime, data } = value;
  return mime === "image/jpeg" && typeof data === "string"
    && data.length > 0 && data.length <= MAX_SLEEVE_BASE64_LENGTH
    && data.length % 4 === 0 && /^[A-Za-z0-9+/]+={0,2}$/.test(data)
    && !/\s/.test(data);
}

/** Keep only the fields used by the sleeve protocol and display. */
export function projectSleeveImage({ mime, data }: SleeveImageWire): SleeveImageWire {
  return { mime, data };
}

function validDimensions(width: number, height: number): boolean {
  return width > 0 && height > 0 && width <= MAX_SIDE && height <= MAX_SIDE
    && width * height <= MAX_SIDE * MAX_SIDE;
}

function hasBaselineFrame(bytes: Uint8Array): boolean {
  if (bytes[0] !== 0xff || bytes[1] !== 0xd8) return false;
  let offset = 2;
  for (let markers = 0; markers < MAX_JPEG_MARKERS && offset + 3 < bytes.length; markers++) {
    if (bytes[offset++] !== 0xff) return false;
    while (bytes[offset] === 0xff) offset++;
    const marker = bytes[offset++];
    // Only inspect segments before the scan begins.
    if (marker < 0xc0 || (marker >= 0xd0 && marker <= 0xda)) return false;
    const length = (bytes[offset] << 8) | bytes[offset + 1];
    if (length < 2 || offset + length > bytes.length) return false;
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xcc) {
      if (marker !== 0xc0 || length < 8 || bytes[offset + 2] !== 8) return false;
      const components = bytes[offset + 7];
      return (components === 1 || components === 3) && length === 8 + 3 * components
        && validDimensions(
          (bytes[offset + 5] << 8) | bytes[offset + 6],
          (bytes[offset + 3] << 8) | bytes[offset + 4],
        );
    }
    offset += length;
  }
  return false;
}

/** Header admission is sufficient for the relay. Display also decodes the JPEG. */
export function admitSharedSleeve(wire: unknown): Blob | undefined {
  if (!isSleeveImageWire(wire)) return undefined;
  try {
    const bytes = Uint8Array.from(atob(wire.data), (char) => char.charCodeAt(0));
    if (bytes.length > MAX_SHARE_BYTES || !hasBaselineFrame(bytes)) return undefined;
    return new Blob([bytes], { type: wire.mime });
  } catch {
    return undefined;
  }
}

export async function encodeSharedSleeve(blob: Blob): Promise<SleeveImageWire | undefined> {
  if (blob.type !== "image/jpeg" || blob.size > MAX_SHARE_BYTES) return undefined;
  const bytes = new Uint8Array(await blob.arrayBuffer());
  if (!hasBaselineFrame(bytes)) return undefined;
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + 8192)));
  }
  return { mime: "image/jpeg", data: btoa(chunks.join("")) };
}

/** Decode one image at a time per receiver and keep only the latest pending image for each seat.
 * The receiver still checks its session and seat revisions before publishing an in-flight result.
 */
export function createSharedSleeveDecoder() {
  type Job = { wire: SleeveImageWire; resolve: (blob: Blob | undefined) => void };
  const pending = new Map<number, Job>();
  let running = false;

  async function drain() {
    running = true;
    try {
      for (const [seat, job] of pending) {
        pending.delete(seat);
        const blob = admitSharedSleeve(job.wire);
        let bitmap: ImageBitmap | undefined;
        let result: Blob | undefined;
        try {
          if (blob) {
            bitmap = await createImageBitmap(blob);
            if (validDimensions(bitmap.width, bitmap.height)) result = blob;
          }
        } catch {
          // Fall back to pattern and color on decode failure.
        } finally {
          bitmap?.close();
        }
        job.resolve(result);
      }
    } finally {
      running = false;
    }
  }

  function drop(seat: number) {
    pending.get(seat)?.resolve(undefined);
    pending.delete(seat);
  }

  return {
    decode(seat: number, wire: SleeveImageWire): Promise<Blob | undefined> {
      return new Promise((resolve) => {
        drop(seat);
        pending.set(seat, { wire, resolve });
        if (!running) void drain();
      });
    },
    drop,
    clear() {
      for (const seat of pending.keys()) drop(seat);
    },
  };
}

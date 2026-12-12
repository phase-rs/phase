import { describe, expect, it, vi } from "vitest";
import { admitSharedSleeve, createSharedSleeveDecoder } from "../sharedSleeveImage";

function jpeg(width: number, height: number, marker = 0xc0, appLength = 4) {
  return {
    mime: "image/jpeg" as const,
    data: btoa(String.fromCharCode(
      0xff, 0xd8, 0xff, 0xe0, 0, appLength, 1, 2,
      0xff, marker, 0, 11, 8, height >> 8, height & 255, width >> 8, width & 255,
      1, 1, 0x11, 0,
    )),
  };
}

describe("shared sleeve JPEG admission", () => {
  it("admits a baseline header without decoding pixels", () => {
    expect(admitSharedSleeve(jpeg(750, 1045))).toMatchObject({ type: "image/jpeg", size: 21 });
  });

  it.each([
    jpeg(1051, 750), jpeg(750, 1051), jpeg(0, 750), jpeg(750, 0),
    jpeg(750, 750, 0xc2), jpeg(750, 750, 0xc1), jpeg(750, 750, 0xc0, 255),
    { mime: "image/jpeg", data: "AAAA" },
  ])("rejects invalid or unsupported headers %#", (image) => {
    expect(admitSharedSleeve(image)).toBeUndefined();
  });

  it("runs one decode at a time, supersedes queued work, and closes decoded bitmaps", async () => {
    const close = vi.fn();
    let release!: (bitmap: ImageBitmap) => void;
    const bitmap = { width: 10, height: 10, close } as unknown as ImageBitmap;
    const decode = vi.fn().mockImplementationOnce(() => new Promise<ImageBitmap>((resolve) => {
      release = resolve;
    })).mockResolvedValue({ ...bitmap, width: 1051 });
    vi.stubGlobal("createImageBitmap", decode);
    try {
      const decoder = createSharedSleeveDecoder();
      const first = decoder.decode(0, jpeg(10, 10));
      const superseded = decoder.decode(1, jpeg(10, 10));
      const latest = decoder.decode(1, jpeg(20, 20));
      await expect(superseded).resolves.toBeUndefined();
      expect(decode).toHaveBeenCalledOnce();
      release(bitmap);
      await expect(first).resolves.toBeInstanceOf(Blob);
      await expect(latest).resolves.toBeUndefined();
      expect(decode).toHaveBeenCalledTimes(2);
      expect(close).toHaveBeenCalledTimes(2);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

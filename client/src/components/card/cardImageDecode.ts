interface Decode {
  key: string;
  ready: boolean;
  promise: Promise<boolean>;
}
const decodes = new WeakMap<HTMLImageElement, Decode>();
export const imageKey = (image: HTMLImageElement) => JSON.stringify([image.src, image.srcset, image.sizes, image.currentSrc]);

/** `image`'s decode of its current source, shared by everyone who waits for it. */
export function decodeCardImage(image: HTMLImageElement): Decode {
  const key = imageKey(image);
  const previous = decodes.get(image);
  if (previous?.key === key) return previous;
  const promise = (image.decode?.() ?? Promise.resolve()).then(
    () => {
      entry.ready = decodes.get(image) === entry && imageKey(image) === key;
      return entry.ready;
    },
    () => {
      // Not kept: a retry at the same URL decodes again.
      if (decodes.get(image) === entry) decodes.delete(image);
      return false;
    },
  );
  const entry: Decode = { key, ready: false, promise };
  decodes.set(image, entry);
  return entry;
}

/** Whether `image`'s current source has decoded, once that is known. */
export const cardImageReady = (image: HTMLImageElement): Promise<boolean> => decodeCardImage(image).promise;

export function cardImageDecoded(image: HTMLImageElement): boolean {
  return image.complete && image.naturalWidth > 0 && decodeCardImage(image).ready;
}

/** Lets a source that failed be tried again. */
export function forgetCardImage(image: HTMLImageElement): void {
  decodes.delete(image);
}

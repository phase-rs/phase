import { useCallback, useLayoutEffect, useRef, useState, type ImgHTMLAttributes, type ReactNode } from "react";

import { decodeCardImage, forgetCardImage, imageKey } from "./cardImageDecode.ts";

type Props = Omit<ImgHTMLAttributes<HTMLImageElement>, "onLoad" | "onError"> & {
  fallback: ReactNode;
  onReady?: (image: HTMLImageElement) => void;
  onFailure?: () => void;
};

/** Keep a sized card back until the actual responsive image decodes. */
export function DecodedCardImage(props: Props) {
  return <DecodedImage key={JSON.stringify([props.src, props.srcSet, props.sizes])} {...props} />;
}

function DecodedImage({ fallback, onReady, onFailure, style, ...attributes }: Props) {
  const ref = useRef<HTMLImageElement>(null);
  const live = useRef(false);
  const started = useRef<Promise<boolean> | null>(null);
  const callbacks = useRef({ onReady, onFailure });
  const [ready, setReady] = useState(false);

  useLayoutEffect(() => { callbacks.current = { onReady, onFailure }; }, [onReady, onFailure]);
  const load = useCallback((image: HTMLImageElement) => {
    const { promise, key } = decodeCardImage(image);
    if (started.current === promise) return;
    started.current = promise;
    setReady(false);
    void promise.then((decoded) => {
      if (!live.current || started.current !== promise || imageKey(image) !== key) return;
      if (!decoded) callbacks.current.onFailure?.();
      else {
        setReady(true);
        callbacks.current.onReady?.(image);
      }
    });
  }, []);
  useLayoutEffect(() => {
    live.current = true;
    const image = ref.current;
    if (image?.complete && image.naturalWidth > 0) load(image);
    return () => { live.current = false; };
  }, [load]);

  return (
    <span style={{ display: "contents" }} data-card-image-pending={!ready ? "" : undefined}>
      <img
        {...attributes}
        ref={ref}
        style={{ ...style, opacity: ready ? style?.opacity : 0 }}
        onLoad={(event) => load(event.currentTarget)}
        onError={(event) => {
          started.current = null;
          forgetCardImage(event.currentTarget);
          setReady(false);
          callbacks.current.onFailure?.();
        }}
      />
      {!ready && (
        <span aria-hidden style={{ position: "absolute", inset: 0, pointerEvents: "none" }}>
          {fallback}
        </span>
      )}
    </span>
  );
}

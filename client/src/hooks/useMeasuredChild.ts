import { useLayoutEffect, useState } from "react";

export interface MeasuredBox {
  w: number;
  h: number;
}

const EMPTY: MeasuredBox = { w: 0, h: 0 };

/**
 * The rendered size of the first child of `host`, kept current as that child
 * resizes, is replaced, or goes away (a component that renders nothing leaves
 * the host empty: 0 x 0). Give the host `display: contents` to measure a child
 * without adding a box of its own to the layout.
 *
 * It reads before the first paint, and again whenever `host` or `key` changes
 * (pass the seat, so another seat's dock is read afresh even when React reuses
 * the node), and until then the size is 0 x 0: a caller never sees another host's or seat's size. Without `ResizeObserver` the child is still
 * read on mount and whenever it is replaced, just not when it resizes.
 */
export function useMeasuredChild(host: HTMLElement | null, key?: unknown): MeasuredBox {
  const [measured, setMeasured] = useState<{ host: HTMLElement | null; key: unknown; box: MeasuredBox }>(
    { host: null, key: undefined, box: EMPTY },
  );

  useLayoutEffect(() => {
    if (!host) return;
    let resize: ResizeObserver | null = null;
    const read = () => {
      const rect = host.firstElementChild?.getBoundingClientRect();
      const next = { w: Math.ceil(rect?.width ?? 0), h: Math.ceil(rect?.height ?? 0) };
      setMeasured((prev) => (prev.host === host && Object.is(prev.key, key) && prev.box.w === next.w && prev.box.h === next.h
        ? prev : { host, key, box: next }));
    };
    const attach = () => {
      resize?.disconnect();
      resize = null;
      if (typeof ResizeObserver !== "undefined" && host.firstElementChild) {
        resize = new ResizeObserver(read);
        resize.observe(host.firstElementChild);
      }
      read();
    };
    attach();
    const swap = new MutationObserver(attach);
    swap.observe(host, { childList: true });
    return () => {
      resize?.disconnect();
      swap.disconnect();
    };
  }, [host, key]);

  return host && measured.host === host && Object.is(measured.key, key) ? measured.box : EMPTY;
}

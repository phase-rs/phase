import { type RefObject, useEffect } from "react";

import { usePreferencesStore } from "../stores/preferencesStore.ts";

/**
 * The lane changes the frame's margin; laying out once and sliding with a
 * transform keeps the move on the compositor.
 *
 * A resize reads the running glide's translate instead of cancelling it first:
 * an interrupted glide starts from where the board is drawn, and a resize that
 * does not move the board leaves the glide alone.
 */
export function useLaneGlide(root: RefObject<HTMLElement | null>) {
  useEffect(() => {
    const el = root.current;
    if (!el) return;
    let left = el.getBoundingClientRect().left;
    let width = window.innerWidth;
    let height = window.innerHeight;
    let animation: Animation | null = null;

    const onResize = () => {
      const drawn = el.getBoundingClientRect().left;
      let shift = 0;
      if (animation !== null) {
        const transform = getComputedStyle(el).transform;
        shift = transform && transform !== "none" ? new DOMMatrixReadOnly(transform).m41 : 0;
      }
      const nextLeft = drawn - shift;
      const nextWidth = window.innerWidth;
      const nextHeight = window.innerHeight;
      const moved = Math.abs(nextLeft - left) > 0.5;
      const sameWindow = nextWidth === width && nextHeight === height;
      if (!moved && sameWindow) return;
      animation?.cancel();
      animation = null;
      if (
        moved &&
        sameWindow &&
        !window.matchMedia("(prefers-reduced-motion: reduce)").matches &&
        usePreferencesStore.getState().animationSpeedMultiplier > 0 &&
        typeof el.animate === "function"
      ) {
        const from = left + shift - nextLeft;
        const glide = el.animate(
          [{ transform: `translateX(${from}px)` }, { transform: "translateX(0)" }],
          { duration: 200, easing: "ease-in-out" },
        );
        glide.onfinish = () => {
          if (animation === glide) animation = null;
        };
        animation = glide;
      }
      left = nextLeft;
      width = nextWidth;
      height = nextHeight;
    };

    const observer = new ResizeObserver(onResize);
    observer.observe(el);
    return () => {
      observer.disconnect();
      animation?.cancel();
    };
  }, [root]);
}

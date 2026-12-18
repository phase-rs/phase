import { type RefObject, useEffect } from "react";

/**
 * The lane changes the frame's margin; laying out once and sliding with a
 * transform keeps the move on the compositor.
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
      // The drawn left includes a running glide; the stored left is the layout
      // position, measured with the transform cancelled.
      const visualLeft = el.getBoundingClientRect().left;
      const running = animation !== null;
      animation?.cancel();
      animation = null;
      const nextLeft = el.getBoundingClientRect().left;
      const nextWidth = window.innerWidth;
      const nextHeight = window.innerHeight;
      const moved = Math.abs(nextLeft - left) > 0.5;
      if (
        moved &&
        nextWidth === width &&
        nextHeight === height &&
        !window.matchMedia("(prefers-reduced-motion: reduce)").matches &&
        typeof el.animate === "function"
      ) {
        const from = running ? visualLeft - nextLeft : left - nextLeft;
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

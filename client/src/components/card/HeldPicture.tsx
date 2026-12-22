import { useLayoutEffect, useRef } from "react";

/** A picture taken from another tile, for one whose own art has not decoded
 *  yet. Each tile draws its own copy: one canvas element cannot stand in two
 *  places. */
export function HeldPicture({ picture, className }: { picture: HTMLCanvasElement; className?: string }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    canvas.width = picture.width;
    canvas.height = picture.height;
    canvas.getContext("2d")?.drawImage(picture, 0, 0);
  }, [picture]);
  return <canvas ref={ref} aria-hidden="true" data-held-picture="" className={className} />;
}

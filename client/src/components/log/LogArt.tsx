import { useCardImage } from "../../hooks/useCardImage.ts";

export function LogArt({ name }: { name: string }) {
  const { src, isLoading, advanceFailedSource } = useCardImage(name, { size: "art_crop" });
  if (!isLoading && !src) return null;

  return (
    <img
      data-log-art=""
      src={isLoading ? undefined : src ?? undefined}
      alt=""
      draggable={false}
      onError={() => { if (src) advanceFailedSource?.(src); }}
      className="mt-0.5 block h-9 w-11 shrink-0 rounded-md object-cover [@container_game-log_(height<260px)]:mt-0 [@container_game-log_(height<260px)]:h-6 [@container_game-log_(height<260px)]:w-8"
    />
  );
}

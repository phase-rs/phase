import type { TokenImageRef } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";

export function LogArt({ name, token }: { name: string; token?: TokenImageRef | null }) {
  // A token's art comes from the reference the engine logged, never from a card of the same name.
  const { src, isLoading, advanceFailedSource } = useCardImage(name, { size: "art_crop", isToken: !!token, tokenImageRef: token });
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

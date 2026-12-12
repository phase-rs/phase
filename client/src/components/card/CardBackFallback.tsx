import { useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { resolveBack, type BackPresentation } from "../../services/sleeves.ts";
import { useGameStore } from "../../stores/gameStore";
import { gameSleeveImageForSeat, useGameSleeveImage } from "../../services/gameSleeves";
import { useCardBackImage } from "../../hooks/useCardImage.ts";

interface CardBackFallbackProps {
  sleeve?: BackPresentation;
  className?: string;
  style?: CSSProperties;
}

/** A fixed public card back. Its API deliberately cannot carry face identity. */
export function CardBackFallback({ sleeve, className = "", style }: CardBackFallbackProps) {
  const { t } = useTranslation("game");
  const { src, advanceFailedSource } = useCardBackImage();
  const playerId = usePlayerId();
  const spectator = useSpectatorMode();
  const showOpponents = usePreferencesStore((s) => s.showOpponentsSleeves);
  const gameId = useGameStore((s) => s.gameId);
  const viewer = spectator ? null : playerId;
  const receiveShared = usePreferencesStore((s) => s.receiveSharedSleeves);
  const imageUrl = useGameSleeveImage((images) => {
    const image = gameSleeveImageForSeat(images, gameId, sleeve?.seat, viewer);
    return image?.source === "shared" && !receiveShared ? undefined : image?.url;
  });
  const [failedSleeveSrc, setFailedSleeveSrc] = useState<string>();
  const sleeveSrc = resolveBack(sleeve, viewer, showOpponents, imageUrl === failedSleeveSrc ? undefined : imageUrl);
  const label = t("hand.cardBack");

  if (sleeveSrc && sleeveSrc !== failedSleeveSrc) {
    return (
      <img
        src={sleeveSrc}
        alt={label}
        draggable={false}
        className={`aspect-[488/680] object-cover object-center ${className}`}
        style={style}
        onError={() => setFailedSleeveSrc(sleeveSrc)}
      />
    );
  }

  if (src) {
    return (
      <img
        src={src}
        alt={label}
        draggable={false}
        className={`object-cover ${className}`}
        style={style}
        onError={() => advanceFailedSource?.(src)}
      />
    );
  }

  return (
    <div
      role="img"
      aria-label={label}
      className={`aspect-[488/680] overflow-hidden bg-[#17191d] p-[6%] ${className}`}
      style={style}
    >
      <div className="h-full w-full rounded-[8%] border border-slate-500/40 bg-[radial-gradient(circle_at_center,#344055_0%,#1e293b_38%,#080b12_75%)] shadow-[inset_0_0_0_2px_rgba(255,255,255,0.04)]" />
    </div>
  );
}

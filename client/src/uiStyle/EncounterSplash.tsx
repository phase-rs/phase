import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation } from "react-router";

import { usePlayerId } from "../hooks/usePlayerId";
import { useSpectatorMode } from "../hooks/useSpectatorMode";
import { useGameStore } from "../stores/gameStore";
import { getPlayerDisplayName } from "../stores/multiplayerStore";
import { isOnSameSide } from "../viewmodel/gameResult";

const SPLASH_MS = 1900;

/**
 * The match-up splash: who is playing whom, once, when a match opens. Any press
 * or key skips it, and is spent on that: what is under it can't be seen yet.
 */
export function EncounterSplash() {
  const { t } = useTranslation("game");
  const { pathname } = useLocation();
  const matchPath = pathname.startsWith("/game/") ? pathname : null;
  const localPlayer = usePlayerId();
  const ownSeat = useSpectatorMode() ? undefined : localPlayer;
  // Seats, not the whole state: the board re-renders often, this does not.
  const ready = useGameStore((state) => (state.gameState?.players.length ?? 0) > 1);
  const [shownFor, setShownFor] = useState<string | null>(null);
  const showing = matchPath !== null && ready && shownFor !== matchPath;

  useEffect(() => {
    if (!showing) return;
    const finish = () => setShownFor(matchPath);
    const skip = (event: Event) => {
      event.preventDefault();
      event.stopPropagation();
      finish();
    };
    // Timed from when it is on screen. The board mounts with it and can hold up
    // the first paint for longer than the splash lasts.
    let timer: ReturnType<typeof setTimeout> | undefined;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => { timer = setTimeout(finish, SPLASH_MS); });
    });
    window.addEventListener("keydown", skip, true);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      window.removeEventListener("keydown", skip, true);
    };
  }, [showing, matchPath]);

  if (!showing) return null;
  const state = useGameStore.getState().gameState;
  if (!state) return null;
  const mine = state.players.filter((player) => isOnSameSide(localPlayer, player.id, state.derived));
  const theirs = state.players.filter((player) => !isOnSameSide(localPlayer, player.id, state.derived));
  const side = (players: typeof mine) => players.map(({ id }) => {
    const name = getPlayerDisplayName(id, ownSeat, ownSeat === undefined ? "seat" : "opponent");
    return <li key={id}><em>{[...name][0]?.toLocaleUpperCase()}</em><span>{name}</span></li>;
  });

  return (
    <div className="enc" aria-hidden="true" data-testid="encounter-splash" onClick={() => setShownFor(matchPath)}>
      <div className="enc__bg" />
      <ul className="enc__side enc__side--mine">{side(mine)}</ul>
      <strong className="enc__vs">{t("encounterSplash.versus")}</strong>
      <ul className="enc__side enc__side--theirs">{side(theirs)}</ul>
    </div>
  );
}

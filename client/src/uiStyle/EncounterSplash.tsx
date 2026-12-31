import { useEffect, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { useLocation } from "react-router";

import { usePlayerId } from "../hooks/usePlayerId";
import { usePresentationPace } from "../hooks/usePresentationPace";
import { useSpectatorMode } from "../hooks/useSpectatorMode";
import { useGameStore } from "../stores/gameStore";
import { getPlayerDisplayName } from "../stores/multiplayerStore";
import { isTeammateSeat } from "../viewmodel/gameStateView";
import { endMatchIntro, useMatchIntro } from "./matchIntro";

/** At normal animation speed. The stylesheets time their entrances to it, by `--st-pace`. */
const SPLASH_MS = 1900;

/**
 * The match-up splash: who is playing, once, when a match opens (`matchIntro`).
 * Two players face off; more are a roster of seats, each on its own, because the
 * others are not one side. Any press or key skips it, and is spent on that: what
 * is under it can't be seen yet.
 */
export function EncounterSplash() {
  const { t } = useTranslation("game");
  const { pathname } = useLocation();
  const localPlayer = usePlayerId();
  const ownSeat = useSpectatorMode() ? undefined : localPlayer;
  const pace = usePresentationPace();
  const showing = useMatchIntro((intro) => intro.showing !== null) && pathname.startsWith("/game/");

  useEffect(() => {
    if (!showing) return;
    const skip = (event: Event) => {
      event.preventDefault();
      event.stopPropagation();
      endMatchIntro();
    };
    // Timed from when it is on screen. The board mounts with it and can hold up
    // the first paint for longer than the splash lasts.
    let timer: ReturnType<typeof setTimeout> | undefined;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => { timer = setTimeout(endMatchIntro, SPLASH_MS * pace); });
    });
    window.addEventListener("keydown", skip, true);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      window.removeEventListener("keydown", skip, true);
    };
  }, [showing, pace]);

  // Read once, not subscribed to: the board re-renders often, this does not.
  const state = showing ? useGameStore.getState().gameState : null;
  if (!state) return null;
  const duel = state.players.length === 2;

  return (
    <div
      className="enc"
      data-layout={duel ? "duel" : "roster"}
      style={{ "--st-pace": pace } as CSSProperties}
      aria-hidden="true"
      data-testid="encounter-splash"
      onClick={endMatchIntro}
    >
      <div className="enc__bg" />
      <ul className="enc__seats">
        {state.players.map(({ id }) => {
          const name = getPlayerDisplayName(id, ownSeat, ownSeat === undefined ? "seat" : "opponent");
          return (
            <li key={id} data-near={id === localPlayer}>
              <em>{[...name][0]?.toLocaleUpperCase()}</em>
              <span>{name}</span>
              {ownSeat !== undefined && isTeammateSeat(state, ownSeat, id) && <small>{t("opponentHud.ally")}</small>}
            </li>
          );
        })}
      </ul>
      {duel && <strong className="enc__vs">{t("encounterSplash.versus")}</strong>}
    </div>
  );
}

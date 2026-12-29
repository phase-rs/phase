import { EncounterSplash } from "./EncounterSplash";
import { MatchFx } from "./MatchFx";
import { RouteTransition } from "./RouteTransition";
import { SelectFx } from "./SelectFx";
import type { ArcadeStyle } from "./uiStyle";
import { useStyleMotion } from "./useStyleMotion";

/**
 * Everything a non-default interface style draws over the app: screen changes,
 * press feedback, the match-up splash and match effects. It is loaded only when
 * such a style is chosen, only decorates, and never holds up the game: apart from
 * the skippable splash it takes no input.
 */
export default function UiStyleLayer({ style }: { style: ArcadeStyle }) {
  if (!useStyleMotion()) return null;
  return (
    <>
      <RouteTransition style={style} />
      <SelectFx />
      <MatchFx />
      <EncounterSplash />
    </>
  );
}

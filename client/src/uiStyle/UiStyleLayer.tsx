import { useActiveUiStyle } from "./applyUiStyle";
import { EncounterSplash } from "./EncounterSplash";
import { MatchFx } from "./MatchFx";
import { RouteTransition } from "./RouteTransition";
import { SelectFx } from "./SelectFx";
import type { ArcadeStyle } from "./uiStyle";

/**
 * Everything a non-default interface style draws over the app: screen changes,
 * press feedback, the match-up splash and match effects. It is loaded only when
 * such a style is chosen, only decorates, and never holds up the game: apart from
 * the skippable splash it takes no input.
 */
export default function UiStyleLayer({ style }: { style: ArcadeStyle }) {
  const moves = useActiveUiStyle((state) => state.moves);
  if (!moves) return null;
  return (
    <>
      <RouteTransition style={style} />
      <SelectFx />
      <MatchFx />
      <EncounterSplash />
    </>
  );
}

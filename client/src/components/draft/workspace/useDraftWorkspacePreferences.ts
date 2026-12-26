import { useEffect, useState } from "react";

import {
  loadDraftWorkspacePreferences,
  subscribeDraftBuilderLayoutChoices,
  withBuilderLayoutChoices,
} from "./workspacePreferences";

/** Settings can change during setup, the intro, or another interval with no board mounted. */
export function useDraftWorkspacePreferences() {
  const [preferences, setPreferences] = useState(loadDraftWorkspacePreferences);
  useEffect(() => subscribeDraftBuilderLayoutChoices((choices) => {
    setPreferences((current) => withBuilderLayoutChoices(current, choices));
  }), []);
  return [preferences, setPreferences] as const;
}

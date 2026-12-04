import type { PriorityPassingMode } from "../adapter/types";
import { usePreferencesStore } from "./preferencesStore";
import { useUiStore } from "./uiStore";

/**
 * The mode the engine must hold for this player.
 *
 * CR 117.1: Full Control is a standing refusal to give up any priority window,
 * so it has to be engine state, not a frontend flag. An auto-pass session
 * another player installed (Resolve All) is driven inside the engine's own
 * priority loop and never consults a client, so a purely local toggle could not
 * stop it. It stays a per-session `uiStore` toggle in the UI — this only
 * projects it onto the synced preference while it is on.
 */
export function effectivePriorityPassingMode(): PriorityPassingMode {
  return useUiStore.getState().fullControl
    ? "FullControl"
    : usePreferencesStore.getState().priorityPassingMode;
}

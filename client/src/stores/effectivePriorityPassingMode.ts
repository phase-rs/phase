import type { PriorityPassingMode } from "../adapter/types";
import { usePreferencesStore } from "./preferencesStore";

/**
 * The mode the engine must hold for this player.
 *
 * CR 117.1: Full Control is a standing refusal to give up any priority window,
 * so it has to be engine state, not a frontend flag. An auto-pass session
 * another player installed (Resolve All) is driven inside the engine's own
 * priority loop and never consults a client, so a purely local toggle could not
 * stop it. The persisted preference is the one selected mode (Full Control is
 * one of its values); it is sent once per engine session and whenever it
 * changes, never re-sent because the engine interrupted it.
 */
export function effectivePriorityPassingMode(): PriorityPassingMode {
  return usePreferencesStore.getState().priorityPassingMode;
}

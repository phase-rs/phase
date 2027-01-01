import type { QuietTurns } from "../../components/animation/cardVfx/quietTurns.ts";

/** The WebGL calls the card VFX warm-up makes itself: no parallel compile
 *  extension, and a GPU that has always caught up. */
export function fakeWarmUpGl() {
  return {
    SIGNALED: 1,
    getExtension: () => null,
    isContextLost: () => false,
    getProgramParameter: () => true,
    fenceSync: () => ({}),
    flush() {},
    getSyncParameter: () => 1,
    deleteSync() {},
  };
}

/** Quiet turns on a board that is always quiet: they follow at once. */
export function instantQuietTurns(): QuietTurns {
  let ended = false;
  const turn = () => new Promise<void>((resolve) => {
    if (!ended) resolve();
  });
  return { quiet: turn, dispose: () => { ended = true; } };
}

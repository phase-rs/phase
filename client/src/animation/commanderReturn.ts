import type { GameState } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";
import { rememberCardLanding } from "./cardLanding.ts";
import { trackFlight } from "./presentationTail.ts";
import { visibleSlotBand } from "./stackAnchor.ts";
import type { AnimationEvent } from "./types.ts";

const DECODE_WAIT_MS = 1_000;
const PHASE_MS = 350;

type ReturnEvent = Extract<AnimationEvent, { type: "ZoneChanged" }>;

function isCommanderReturn(event: AnimationEvent, post: GameState | null): event is ReturnEvent {
  if (event.type !== "ZoneChanged") return false;
  const { object_id, from, to, record } = event.data;
  if (to !== "Command" || from === null || from === "Stack" || from === "Command") return false;
  const card = post?.objects[object_id];
  return card?.is_commander === true && card.zone === "Command"
    && (record?.entered_incarnation == null || card.incarnation === record.entered_incarnation);
}

type Cue = { ready: () => boolean; start: (decoded: boolean) => void };
const batches = new WeakMap<GameState, Cue[]>();

/** All tiles claimed in this commit start on one frame, including across seats. */
function joinBatch(post: GameState, cue: Cue): void {
  const pending = batches.get(post);
  if (pending) {
    pending.push(cue);
    return;
  }
  const cues = [cue];
  batches.set(post, cues);
  let frame = requestAnimationFrame(tick);
  const timeout = setTimeout(start, DECODE_WAIT_MS);
  function tick() {
    let ready = true;
    for (const item of cues) if (!item.ready()) ready = false;
    if (ready) start();
    else frame = requestAnimationFrame(tick);
  }
  function start() {
    clearTimeout(timeout);
    cancelAnimationFrame(frame);
    batches.delete(post);
    for (const item of cues) item.start(item.ready());
  }
}

function playReturn(surface: HTMLElement, post: GameState, seq: number, reduced: boolean): void {
  const { animationSpeedMultiplier, vfxQuality } = usePreferencesStore.getState();
  if (animationSpeedMultiplier <= 0 || document.hidden) return;
  const art = surface.querySelector<HTMLElement>("[data-commander-return-art]");
  if (!art || !visibleSlotBand(art, art.getBoundingClientRect()).width) return;
  const tax = surface.querySelector<HTMLElement>("[data-commander-return-tax]");
  const taxOnly = reduced || skipsDrawMotion() || vfxQuality === "minimal"
    || (art.dataset.commanderReturnArt !== "loading" && !art.querySelector("img"));
  const glow = tax ?? surface.querySelector<HTMLElement>("[data-commander-return-place]");
  if (!glow || (taxOnly && !tax)) return;

  const durationMs = PHASE_MS * animationSpeedMultiplier;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let stopped = false;
  const stop = () => {
    stopped = true;
    clearTimeout(timer);
    delete art.dataset.commanderPhase;
    delete glow.dataset.commanderReturnGlow;
    surface.style.removeProperty("--commander-return-duration");
    finish();
  };
  const finish = trackFlight(seq, stop);
  const start = (decoded: boolean) => {
    if (stopped || !art.isConnected || (!decoded && !tax)) return stop();
    // The line is on the picture's parent; it and the tax inherit from the tile.
    surface.style.setProperty("--commander-return-duration", `${durationMs}ms`);
    if (decoded) art.dataset.commanderPhase = "line";
    else delete art.dataset.commanderPhase;
    glow.dataset.commanderReturnGlow = decoded ? "pop" : "still";
    timer = setTimeout(stop, durationMs + 30);
  };
  if (taxOnly) {
    start(false);
    return;
  }

  art.dataset.commanderPhase = "waiting";
  let image: HTMLImageElement | null = null;
  let source = "";
  let decoded: boolean | undefined;
  joinBatch(post, {
    start: (ready) => start(ready && decoded === true),
    ready: () => {
      if (stopped || !art.isConnected) return true;
      if (art.dataset.commanderReturnArt === "loading") return false;
      const current = art.querySelector("img");
      if (!current || (current.complete && !current.naturalWidth)) {
        decoded = false;
        return true;
      }
      if (!current.complete) return false;
      const url = current.currentSrc || current.src;
      if (current !== image || url !== source) {
        image = current;
        source = url;
        decoded = undefined;
        void current.decode().then(() => {
          if (image === current && source === url) decoded = true;
        }, () => {
          if (image === current && source === url) decoded = false;
        });
      }
      return decoded !== undefined;
    },
  });
}

/** Register a tile claim without changing the departure, step wait or commit. */
export function rememberCommanderReturn(event: AnimationEvent, post: GameState | null, seq: number, reduced: boolean): void {
  if (!post || !isCommanderReturn(event, post)) return;
  const id = event.data.object_id;
  const { gameSessionGeneration } = useGameStore.getState();
  rememberCardLanding(id, post.objects[id].incarnation ?? 0, gameSessionGeneration, seq, (surface) => {
    const { gameState, presentedEvents } = useGameStore.getState();
    if (!gameState || !presentedEvents?.has(event) || !isCommanderReturn(event, gameState)) return;
    playReturn(surface, gameState, seq, reduced);
  });
}

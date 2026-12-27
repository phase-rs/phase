import type { GameState } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";
import { rememberCardLanding } from "./cardLanding.ts";
import { trackFlight } from "./presentationTail.ts";
import type { AnimationEvent } from "./types.ts";

const DECODE_WAIT_MS = 1_000;
// CSS runs for 350 ms; leave one paint of slack before retiring its end state.
const CLEAR_PHASE_MS = 380;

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
  const glow = surface.querySelector<HTMLElement>("[data-commander-return-tax]")
    ?? surface.querySelector<HTMLElement>("[data-commander-return-place]");
  if (!art || !glow) return;

  let timer: ReturnType<typeof setTimeout> | undefined;
  let stopped = false;
  const stop = () => {
    stopped = true;
    clearTimeout(timer);
    delete art.dataset.commanderPhase;
    delete glow.dataset.commanderReturnGlow;
    finish();
  };
  const finish = trackFlight(seq, stop);
  const start = (decoded: boolean) => {
    if (stopped || !art.isConnected) return stop();
    if (decoded) art.dataset.commanderPhase = document.documentElement.dataset.commanderPhase === "line" ? "line" : "fade";
    else delete art.dataset.commanderPhase;
    glow.dataset.commanderReturnGlow = decoded ? "pop" : "still";
    timer = setTimeout(stop, CLEAR_PHASE_MS);
  };
  if (reduced || skipsDrawMotion() || vfxQuality === "minimal") {
    start(false);
    return;
  }

  art.dataset.commanderPhase = "waiting";
  let image: HTMLImageElement | null = null;
  let source = "";
  let decoded = false;
  joinBatch(post, {
    start,
    ready: () => {
      if (stopped || !art.isConnected) return true;
      const current = art.querySelector("img");
      const url = current?.currentSrc || current?.src || "";
      if (!current?.complete || !current.naturalWidth) return false;
      if (current !== image || url !== source) {
        image = current;
        source = url;
        decoded = false;
        void current.decode().then(() => {
          if (image === current && source === url) decoded = true;
        }, () => {}); // A failed or replaced image gets the normal tile at the deadline.
      }
      return decoded;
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

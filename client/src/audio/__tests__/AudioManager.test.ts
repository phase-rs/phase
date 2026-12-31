import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore";
import { normalizeEvents } from "../../animation/eventNormalizer";
import type { GameEvent } from "../../adapter/types";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { stepsOf } from "../../test/preventedDamageBatches.ts";

// --- Web Audio API mocks ---

const mockGainNode = () => ({
  gain: {
    value: 1,
    cancelScheduledValues: vi.fn(),
    setValueAtTime: vi.fn(),
    linearRampToValueAtTime: vi.fn(),
  },
  connect: vi.fn(),
  disconnect: vi.fn(),
});

const mockBufferSource = () => ({
  buffer: null as AudioBuffer | null,
  connect: vi.fn(),
  start: vi.fn(),
});

const mockOscillator = () => ({
  type: "sine",
  frequency: { setValueAtTime: vi.fn() },
  connect: vi.fn(),
  disconnect: vi.fn(),
  start: vi.fn(),
  stop: vi.fn(),
  onended: null as (() => void) | null,
});

const mockCreateOscillator = vi.fn().mockImplementation(mockOscillator);
let contextState: AudioContextState = "running";
const mockResume = vi.fn().mockResolvedValue(undefined);

const mockMediaElementSource = () => ({
  connect: vi.fn(),
});

const mockAudioBuffer = {} as AudioBuffer;

const mockDecodeAudioData = vi.fn().mockResolvedValue(mockAudioBuffer);
const mockCreateGain = vi.fn().mockImplementation(mockGainNode);
const mockCreateBufferSource = vi.fn().mockImplementation(mockBufferSource);
const mockCreateMediaElementSource = vi
  .fn()
  .mockImplementation(mockMediaElementSource);
const mockClose = vi.fn();

vi.stubGlobal(
  "AudioContext",
  vi.fn().mockImplementation(function () {
    return {
      createGain: mockCreateGain,
      createBufferSource: mockCreateBufferSource,
      createOscillator: mockCreateOscillator,
      resume: mockResume,
      get state() {
        return contextState;
      },
      createMediaElementSource: mockCreateMediaElementSource,
      decodeAudioData: mockDecodeAudioData,
      close: mockClose,
      destination: {},
      currentTime: 0,
    };
  }),
);

// Mock audioCache to avoid IndexedDB
vi.mock("../audioCache", () => ({
  fetchWithCache: vi.fn().mockImplementation(async (url: string) => {
    const response = await fetch(url);
    return response.arrayBuffer();
  }),
  getCachedManifest: vi.fn().mockResolvedValue(null),
  cacheThemeManifest: vi.fn().mockResolvedValue(undefined),
  clearThemeCache: vi.fn().mockResolvedValue(undefined),
}));

// Mock fetch for SFX preloading
const mockArrayBuffer = new ArrayBuffer(8);
vi.stubGlobal(
  "fetch",
  vi.fn().mockResolvedValue({
    arrayBuffer: () => Promise.resolve(mockArrayBuffer),
  }),
);

// Mock HTMLAudioElement
const mockAudioPlay = vi.fn().mockResolvedValue(undefined);
const mockAudioPause = vi.fn();

vi.stubGlobal(
  "Audio",
  vi.fn().mockImplementation(function () {
    return {
      play: mockAudioPlay,
      pause: mockAudioPause,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      crossOrigin: null,
    };
  }),
);

// Import after mocks are set up
import { audioManager, initAudioOnInteraction } from "../AudioManager";
import { PLANESWALKER_THEME } from "../planeswalkerTheme";

describe("AudioManager", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    contextState = "running";
    mockResume.mockReset().mockResolvedValue(undefined);

    // This suite exercises post-boot behavior; in production ensurePreload()
    // arms device-open right after the boot-health verdict.
    audioManager.armDeviceOpen();

    // Reset preferences to defaults
    act(() => {
      usePreferencesStore.setState({
        masterVolume: 100,
        sfxVolume: 70,
        musicVolume: 40,
        sfxMuted: false,
        musicMuted: false,
        masterMuted: false,
      });
    });
  });

  afterEach(() => {
    audioManager.dispose();
  });

  // --- warmUp ---

  it("warmUp creates AudioContext and gain nodes", () => {
    audioManager.warmUp();

    expect(AudioContext).toHaveBeenCalledOnce();
    // Two gain nodes: sfxGain + musicGain
    expect(mockCreateGain).toHaveBeenCalledTimes(2);
  });

  it("warmUp applies saved volume preferences", () => {
    act(() => {
      usePreferencesStore.setState({ sfxVolume: 50, musicVolume: 30 });
    });

    audioManager.warmUp();

    const gains = mockCreateGain.mock.results;
    // First gain = sfxGain, second = musicGain
    expect(gains[0].value.gain.value).toBe(0.5);
    expect(gains[1].value.gain.value).toBe(0.3);
  });

  // --- preloadSfx ---

  it("preloadSfx fetches and decodes all unique SFX files", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();

    // Planeswalker SFX map has 15 entries with one shared URL:
    // sfx_combat_block (DamageDealt + BlockersDeclared)
    // Unique files = 15 - 1 shared = 14
    expect(fetch).toHaveBeenCalledTimes(14);
    expect(mockDecodeAudioData).toHaveBeenCalledTimes(14);
  });

  it("preloadSfx handles individual fetch failures gracefully", async () => {
    const consoleSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(fetch)
      .mockResolvedValueOnce({
        arrayBuffer: () => Promise.resolve(mockArrayBuffer),
      } as Response)
      .mockRejectedValueOnce(new Error("network error"))
      .mockResolvedValue({
        arrayBuffer: () => Promise.resolve(mockArrayBuffer),
      } as Response);

    audioManager.warmUp();
    await audioManager.preloadSfx();

    expect(consoleSpy).toHaveBeenCalled();
    // Should not throw -- remaining files still loaded
    consoleSpy.mockRestore();
  });

  // --- playSfx ---

  it("playSfx creates BufferSourceNode and starts it for mapped events", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();

    audioManager.playSfx("DamageDealt");

    expect(mockCreateBufferSource).toHaveBeenCalled();
    const source = mockCreateBufferSource.mock.results[0].value;
    expect(source.start).toHaveBeenCalled();
  });

  it("playSfx does nothing for unmapped event types", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    audioManager.playSfx("PhaseChanged");

    expect(mockCreateBufferSource).not.toHaveBeenCalled();
  });

  it("playSfx does nothing when sfxMuted", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    act(() => {
      usePreferencesStore.setState({ sfxMuted: true });
    });

    audioManager.playSfx("DamageDealt");

    expect(mockCreateBufferSource).not.toHaveBeenCalled();
  });

  it("playSfx does nothing when masterMuted", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    act(() => {
      usePreferencesStore.setState({ masterMuted: true });
    });

    audioManager.playSfx("DamageDealt");

    expect(mockCreateBufferSource).not.toHaveBeenCalled();
  });

  // --- playCue ---

  it("plays a short two-note cue through the shared SFX volume control", () => {
    usePreferencesStore.setState({ masterVolume: 50, sfxVolume: 40 });
    audioManager.warmUp();

    audioManager.playCue("priority");

    const sfxGain = mockCreateGain.mock.results[0].value;
    expect(sfxGain.gain.value).toBeCloseTo(0.2);
    expect(mockCreateOscillator).toHaveBeenCalledTimes(2);
    const oscillators = mockCreateOscillator.mock.results.map((result) => result.value);
    const envelopes = mockCreateGain.mock.results.slice(2).map((result) => result.value);
    for (const [index, oscillator] of oscillators.entries()) {
      const envelope = envelopes[index];
      expect(oscillator.type).toBe("sine");
      expect(oscillator.connect).toHaveBeenCalledWith(envelope);
      expect(envelope.connect).toHaveBeenCalledWith(sfxGain);
      const start = oscillator.start.mock.calls[0][0] as number;
      const end = oscillator.stop.mock.calls[0][0] as number;
      expect(end - start).toBeGreaterThan(0);
      expect(end).toBeLessThanOrEqual(0.4);
      expect(envelope.gain.setValueAtTime).toHaveBeenCalledWith(0, start);
      expect(envelope.gain.linearRampToValueAtTime).toHaveBeenLastCalledWith(0, end);
      oscillator.onended();
      expect(oscillator.disconnect).toHaveBeenCalledOnce();
      expect(envelope.disconnect).toHaveBeenCalledOnce();
    }
    expect(oscillators[1].start.mock.calls[0][0]).toBeGreaterThan(
      oscillators[0].start.mock.calls[0][0],
    );
    expect(mockCreateBufferSource).not.toHaveBeenCalled();
  });

  it.each([
    { masterMuted: true },
    { sfxMuted: true },
    { masterVolume: 0 },
    { sfxVolume: 0 },
  ])("does not synthesize a cue with silent preferences %j", (prefs) => {
    audioManager.warmUp();
    usePreferencesStore.setState(prefs);

    audioManager.playCue("priority");

    expect(mockCreateOscillator).not.toHaveBeenCalled();
    expect(mockResume).not.toHaveBeenCalled();
  });

  it("does nothing before the audio device has been warmed up", () => {
    audioManager.playCue("priority");

    expect(mockCreateOscillator).not.toHaveBeenCalled();
    expect(mockResume).not.toHaveBeenCalled();
  });

  it("resumes a suspended context before playing exactly one cue", async () => {
    audioManager.warmUp();
    contextState = "suspended";

    audioManager.playCue("priority");
    expect(mockResume).toHaveBeenCalledOnce();
    expect(mockCreateOscillator).not.toHaveBeenCalled();
    await Promise.resolve();

    expect(mockCreateOscillator).toHaveBeenCalledTimes(2);
  });

  it("does not play when resuming is rejected", async () => {
    audioManager.warmUp();
    contextState = "suspended";
    mockResume.mockRejectedValueOnce(new Error("autoplay blocked"));

    audioManager.playCue("priority");
    await Promise.resolve();
    await Promise.resolve();

    expect(mockCreateOscillator).not.toHaveBeenCalled();
  });

  it.each(["dispose", "mute"] as const)(
    "drops a suspended cue if %s happens before resume completes",
    async (change) => {
      audioManager.warmUp();
      contextState = "suspended";
      let finishResume!: () => void;
      mockResume.mockReturnValueOnce(new Promise<void>((resolve) => {
        finishResume = resolve;
      }));

      audioManager.playCue("priority");
      if (change === "dispose") audioManager.dispose();
      else usePreferencesStore.setState({ masterMuted: true });
      finishResume();
      await Promise.resolve();

      expect(mockCreateOscillator).not.toHaveBeenCalled();
    },
  );

  it("drops a suspended cue whose signal aborts before resume completes", async () => {
    audioManager.warmUp();
    contextState = "suspended";
    let finishResume!: () => void;
    mockResume.mockReturnValueOnce(new Promise<void>((resolve) => {
      finishResume = resolve;
    }));
    const controller = new AbortController();

    audioManager.playCue("priority", controller.signal);
    controller.abort();
    finishResume();
    await Promise.resolve();

    expect(mockCreateOscillator).not.toHaveBeenCalled();
  });

  it("does not even resume for a cue whose signal is already aborted", () => {
    audioManager.warmUp();
    contextState = "suspended";
    const controller = new AbortController();
    controller.abort();

    audioManager.playCue("priority", controller.signal);

    expect(mockResume).not.toHaveBeenCalled();
    expect(mockCreateOscillator).not.toHaveBeenCalled();
  });

  it.each(["before cue", "during resume"] as const)(
    "a manager disabled %s neither starts nor resumes further cues",
    async (timing) => {
      // Static import would reuse the sticky disabled singleton across cases;
      // exercise a fresh module boundary rather than mutate private state.
      vi.resetModules();
      const { audioManager: isolated } = await import("../AudioManager");
      isolated.armDeviceOpen();
      isolated.warmUp();
      contextState = "suspended";
      let finishResume!: () => void;
      mockResume.mockReturnValueOnce(new Promise<void>((resolve) => {
        finishResume = resolve;
      }));
      try {
        if (timing === "during resume") isolated.playCue("priority");
        isolated.disable();
        isolated.playCue("priority");
        expect(mockResume).toHaveBeenCalledTimes(timing === "during resume" ? 1 : 0);
        if (timing === "during resume") {
          finishResume();
          await Promise.resolve();
        }
        expect(mockCreateOscillator).not.toHaveBeenCalled();
      } finally {
        isolated.dispose();
      }
    },
  );

  // --- playSfxForStep ---

  it("playSfxForStep consolidates same-type effects into single sound with boosted volume", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();
    mockCreateGain.mockClear();

    audioManager.playSfxForStep([
      { event: { type: "CreatureDestroyed", data: { object_id: 1, source_id: null } }, duration: 400 },
      { event: { type: "CreatureDestroyed", data: { object_id: 2, source_id: null } }, duration: 400 },
      { event: { type: "CreatureDestroyed", data: { object_id: 3, source_id: null } }, duration: 400 },
    ]);

    // Single consolidated sound, not 3 separate ones
    expect(mockCreateBufferSource).toHaveBeenCalledTimes(1);
    // Volume boost gain node created (count=3 -> 1.0 + 3*0.15 = 1.45)
    expect(mockCreateGain).toHaveBeenCalled();
    const boostGain = mockCreateGain.mock.results[0].value;
    expect(boostGain.gain.value).toBe(1.45);
  });

  it("playSfxForStep plays distinct sounds for different effect types in same step", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    audioManager.playSfxForStep([
      { event: { type: "DamageDealt", data: { source_id: 1, target: { Player: 0 }, amount: 3, is_combat: false } }, duration: 600 },
      { event: { type: "LifeChanged", data: { player_id: 0, amount: -3 } }, duration: 600 },
    ]);

    // Two different SFX types -> two sounds
    expect(mockCreateBufferSource).toHaveBeenCalledTimes(2);
  });

  it("playSfxForStep is silent for a hit that was prevented in full", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    // Fog over a swarm with one blocked attacker: both halves of the exchange and the flurry.
    const hits = stepsOf("fog_swarm").flat().flatMap(({ effects }) => effects).filter(({ prevented }) => prevented?.length);
    expect(hits).toHaveLength(3);
    audioManager.playSfxForStep(hits);

    expect(mockCreateBufferSource).not.toHaveBeenCalled();
  });

  it("playSfxForStep maps grouped flurry to DamageDealt and ignores displayOnly LifeChanged", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();

    audioManager.playSfxForStep([
      {
        event: {
          type: "GroupedDamageFlurry",
          data: { player_id: 0, source_ids: [1, 2], total_damage: 2, hit_count: 2, damaging_hit_count: 2 },
        },
        duration: 900,
      },
      {
        event: { type: "LifeChanged", data: { player_id: 0, amount: -2 } },
        duration: 300,
        displayOnly: true,
      },
    ]);

    expect(mockCreateBufferSource).toHaveBeenCalledTimes(1);
  });

  it("gives each drawn card one cue, and plays cards drawn together as one sound", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();
    const events = [101, 102, 103].flatMap((id, index): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id: id, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { player_id: 2, object_id: id, nth_in_turn: index + 1, nth_in_step: index + 1 } },
    ]);
    const [step] = normalizeEvents(events);
    const launches: number[] = [];
    audioManager.playSfxForStep(step.effects, (delayMs) => launches.push(delayMs));
    expect(launches).toHaveLength(3);
    expect(new Set(launches).size).toBe(3);
    expect(mockCreateBufferSource).not.toHaveBeenCalled();
    audioManager.playSfxForStep(step.effects);
    expect(mockCreateBufferSource).toHaveBeenCalledTimes(1);
    mockCreateBufferSource.mockClear();
    audioManager.playSfxForStep(events.map((event) => ({ event, duration: 0 })));
    expect(mockCreateBufferSource).toHaveBeenCalledTimes(1);
  });

  it("keeps tutors silent and retains opening-deal cues", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateBufferSource.mockClear();
    const move = (object_id: number): GameEvent =>
      ({ type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } });
    audioManager.playSfxForStep(normalizeEvents([move(101)])[0].effects);
    expect(mockCreateBufferSource).not.toHaveBeenCalled();

    const objects = {
      101: gameObjectFactory.inHand().build({ id: 101, owner: 2 }),
      102: gameObjectFactory.inHand().build({ id: 102, owner: 2 }),
    };
    const [deal] = normalizeEvents([
      move(101), move(102), { type: "CardsDrawn", data: { player_id: 2, count: 2 } },
    ], { postEventState: buildGameState({ objects }) });
    const launches: number[] = [];
    audioManager.playSfxForStep(deal.effects, (delayMs) => launches.push(delayMs));
    expect(launches).toHaveLength(2);
  });

  it.each([
    ["one draw", 1, 1],
    ["three draws at once", 3, 1.45],
  ])("plays %s at the theme's draw level", async (_, count, boost) => {
    const { volume } = PLANESWALKER_THEME.sfx.find((entry) => entry.eventType === "CardDrawn")!;
    expect(volume).toBe(0.3);
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateGain.mockClear();

    audioManager.playDraws(count);

    expect(mockCreateGain).toHaveBeenCalledTimes(1);
    const gain = mockCreateGain.mock.results[0].value;
    expect(gain.gain.value).toBeCloseTo(volume! * boost);
    const source = mockCreateBufferSource.mock.results.at(-1)!.value;
    expect(source.connect).toHaveBeenCalledWith(gain);
    expect(source.start).toHaveBeenCalledTimes(1);
  });

  it("leaves a sound with no volume of its own at the file's level", async () => {
    audioManager.warmUp();
    await audioManager.preloadSfx();
    mockCreateGain.mockClear();
    mockCreateBufferSource.mockClear();

    audioManager.playSfx("CreatureDestroyed");

    expect(mockCreateBufferSource).toHaveBeenCalledTimes(1);
    expect(mockCreateGain).not.toHaveBeenCalled();
  });

  // --- startMusic / setContext ---

  it("setContext to battlefield creates HTMLAudioElement and plays", () => {
    audioManager.warmUp();
    audioManager.setContext("battlefield");

    expect(Audio).toHaveBeenCalled();
    expect(mockAudioPlay).toHaveBeenCalled();
    expect(mockCreateMediaElementSource).toHaveBeenCalled();
  });

  // --- stopMusic ---

  it("stopMusic fades out and pauses", () => {
    vi.useFakeTimers();

    audioManager.warmUp();
    audioManager.setContext("battlefield");
    audioManager.stopMusic(1.0);

    // Gain ramp scheduled
    const musicGain = mockCreateGain.mock.results[1].value;
    expect(musicGain.gain.linearRampToValueAtTime).toHaveBeenCalledWith(
      0,
      expect.any(Number),
    );

    // After fade duration, audio is paused
    vi.advanceTimersByTime(1000);
    expect(mockAudioPause).toHaveBeenCalled();

    vi.useRealTimers();
  });

  // --- updateVolumes ---

  it("updateVolumes sets gain values from preferences", () => {
    audioManager.warmUp();

    act(() => {
      usePreferencesStore.setState({ sfxVolume: 50, musicVolume: 80 });
    });

    audioManager.updateVolumes();

    const sfxGain = mockCreateGain.mock.results[0].value;
    const musicGain = mockCreateGain.mock.results[1].value;

    expect(sfxGain.gain.value).toBe(0.5);
    expect(musicGain.gain.value).toBe(0.8);
  });

  it("updateVolumes applies masterVolume as a global multiplier", () => {
    audioManager.warmUp();

    act(() => {
      usePreferencesStore.setState({
        masterVolume: 50,
        sfxVolume: 50,
        musicVolume: 80,
      });
    });

    audioManager.updateVolumes();

    const sfxGain = mockCreateGain.mock.results[0].value;
    const musicGain = mockCreateGain.mock.results[1].value;

    expect(sfxGain.gain.value).toBe(0.25);
    expect(musicGain.gain.value).toBe(0.4);
  });

  it("updateVolumes sets gains to 0 when masterMuted", () => {
    audioManager.warmUp();

    act(() => {
      usePreferencesStore.setState({ masterMuted: true });
    });

    audioManager.updateVolumes();

    const sfxGain = mockCreateGain.mock.results[0].value;
    const musicGain = mockCreateGain.mock.results[1].value;

    expect(sfxGain.gain.value).toBe(0);
    expect(musicGain.gain.value).toBe(0);
  });

  // --- initAudioOnInteraction ---

  it("initAudioOnInteraction attaches event listeners and removes them after first fire", () => {
    const addSpy = vi.spyOn(document, "addEventListener");
    const removeSpy = vi.spyOn(document, "removeEventListener");

    initAudioOnInteraction();

    expect(addSpy).toHaveBeenCalledWith("click", expect.any(Function));
    expect(addSpy).toHaveBeenCalledWith("touchstart", expect.any(Function));
    expect(addSpy).toHaveBeenCalledWith("keydown", expect.any(Function));

    // Simulate a click
    const clickHandler = addSpy.mock.calls.find((c) => c[0] === "click")![1];
    (clickHandler as EventListener)(new Event("click"));

    // All listeners should be removed
    expect(removeSpy).toHaveBeenCalledWith("click", expect.any(Function));
    expect(removeSpy).toHaveBeenCalledWith("touchstart", expect.any(Function));
    expect(removeSpy).toHaveBeenCalledWith("keydown", expect.any(Function));

    // AudioContext should have been created
    expect(AudioContext).toHaveBeenCalled();

    addSpy.mockRestore();
    removeSpy.mockRestore();
  });
});

import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../adapter/types.ts";
import { presentMelded } from "../../../animation/choreography/melded.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import type { MeldForgeRequest } from "../../../animation/presenters/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore, type BattlefieldCardDisplay } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { PermanentCard } from "../../board/PermanentCard.tsx";
import { MeldForgeAnimation } from "../MeldForgeAnimation.tsx";
import { MeldPictureProbes } from "../MeldPictureProbes.tsx";

vi.mock("../../../hooks/useCardImage.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../hooks/useCardImage.ts")>()),
  useCardBackImage: () => ({ src: "/back.png", isLoading: false }),
  useCardImage: vi.fn((name: string) => ({
    src: `/${name}.png`, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: () => {},
  })),
}));

vi.mock("../../../hooks/useEngineCardData.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../hooks/useEngineCardData.ts")>()),
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
}));

const SURVIVOR = 50;
const PARTNER = 51;
const LENGTH = 3200;
const DISPLAYS: BattlefieldCardDisplay[] = ["art_crop", "full_card"];

/** A card whose every identity field says "Secret". The engine blanks these for
 *  a player who may not look; kept here, so the client alone must not show them. */
function secretCard(id: number, extra: Partial<GameObject>): GameObject {
  const name = `Secret ${id}`;
  return buildGameObject({
    id, name, zone: "Battlefield", incarnation: 1,
    printed_ref: { oracle_id: `secret-oracle-${id}`, face_name: name },
    ...extra,
  });
}

/** Its controller's own frame also carries the card underneath. */
const UNDERNEATH: GameObject["back_face"] = {
  name: "Secret underneath",
  power: null,
  toughness: null,
  card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
  mana_cost: { type: "Cost", shards: [], generic: 4 },
  keywords: [],
  abilities: [],
  color: ["White"],
};
/** With its marker token's picture over the back, and without one. */
const CAUSES = ["Manifest", undefined] as const;

/** The meld's choreography from the real board tiles of the pair, and its forge. */
function meld(pair: Partial<GameObject>, display: BattlefieldCardDisplay) {
  usePreferencesStore.setState({ battlefieldCardDisplay: display });
  const before = [secretCard(SURVIVOR, pair), secretCard(PARTNER, pair)];
  const after = secretCard(SURVIVOR, {
    ...pair, incarnation: 2, merge_kind: "Meld", merged_components: [SURVIVOR, PARTNER],
  });
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(...before), battlefield: [SURVIVOR, PARTNER] }),
  });
  const event = { type: "Melded" as const, data: { object_id: SURVIVOR, partner_id: PARTNER, controller: 0 } };
  useAnimationStore.setState({
    animationNewState: buildGameState({ objects: buildObjectMap(after), battlefield: [SURVIVOR] }),
    activeStep: { effects: [{ event, duration: LENGTH }], duration: LENGTH, snapshotSeq: 7 },
  });

  const board = (
    <>
      <PermanentCard objectId={SURVIVOR} />
      <PermanentCard objectId={PARTNER} />
      <MeldPictureProbes />
    </>
  );
  const view = render(board);
  // Only a tile with a layout box is copied.
  for (const id of [SURVIVOR, PARTNER]) {
    const tile = document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
    Object.defineProperty(tile, "offsetWidth", { configurable: true, value: 140 });
    Object.defineProperty(tile, "offsetHeight", { configurable: true, value: 100 });
  }

  let request!: MeldForgeRequest;
  presentMelded(
    { event, duration: LENGTH },
    {
      classic: {
        objectRect: () => null,
        center: () => ({ x: 0, y: 0 }),
        spawnMeldForge: (next: MeldForgeRequest) => { request = next; },
        scheduleStepTimeout: () => {},
      },
      owningStepMs: LENGTH, reduceMotion: false, vfxQuality: "full", snapshotSeq: 7,
    } as unknown as Parameters<typeof presentMelded>[1],
  );
  view.rerender(
    <>
      {board}
      <MeldForgeAnimation {...request} onComplete={() => {}} />
    </>,
  );
  return [...document.querySelectorAll<HTMLElement>("[data-tile-stand-in]")];
}

beforeEach(() => {
  useGameStore.getState().reset();
  useAnimationStore.getState().clearQueue();
  vi.mocked(useCardImage).mockClear();
});

afterEach(() => {
  cleanup();
  cancelPresentationTails();
  useAnimationStore.getState().clearQueue();
  useMultiplayerStore.setState({ isSpectator: false });
  useGameStore.getState().reset();
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
});

const views: Array<[string, Partial<GameObject>, () => void]> = [
  ["their controller", { controller: 0, owner: 0, display_visible_to_viewer: true }, () => {}],
  ["an opponent", { controller: 1, owner: 1, display_visible_to_viewer: false }, () => {}],
  ["a spectator", { controller: 1, owner: 1, display_visible_to_viewer: false }, () => {
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ isSpectator: true });
  }],
];

describe("a meld of face-down cards, copied from their board tiles", () => {
  // Face-down cards as meld inputs and result are a state the game cannot produce; kept only to prove no name is looked up.
  it.each(views.flatMap(([viewer, pair, enter]) => DISPLAYS.flatMap((display) =>
    CAUSES.map((cause) => ({ viewer, pair, enter, display, cause })))))(
    "shows $viewer only backs and markers on $display tiles (cause: $cause)",
    ({ pair, enter, display, cause }) => {
      enter();
      const standIns = meld({ ...pair, face_down: true, face_down_cause: cause, back_face: UNDERNEATH }, display);

      expect(standIns).toHaveLength(2);
      for (const standIn of standIns) {
        const pictures = [...standIn.querySelectorAll("img")].map((image) => image.getAttribute("src"));
        // The marker is looked up without a name, so its picture has none here.
        expect(pictures).toHaveLength(cause ? 2 : 1);
        for (const source of pictures) expect(source).toMatch(/\/(back)?\.png$/);
      }
      expect(document.body.innerHTML).not.toMatch(/secret/i);
      expect(JSON.stringify(vi.mocked(useCardImage).mock.calls)).not.toMatch(/secret/i);
    },
  );

  it.each(DISPLAYS)("copies the name of a face-up card from its %s tile", (display) => {
    const standIns = meld({ display_visible_to_viewer: true }, display);

    expect(standIns.map((standIn) => /Secret \d+/.exec(standIn.innerHTML)?.[0]))
      .toEqual([`Secret ${SURVIVOR}`, `Secret ${PARTNER}`]);
  });
});

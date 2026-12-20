import { describe, expect, it } from "vitest";

import type { GameState, ObjectId } from "../../../../../adapter/types.ts";
import { GALLERY_SCENARIOS, galleryBoard } from "../galleryScenarios.ts";

/** Every list that holds `id`, named by the zone it stands for. */
function listsHolding(state: GameState, id: ObjectId): string[] {
  const lists: [string, ObjectId[]][] = [
    ["Battlefield", state.battlefield],
    ["Exile", state.exile],
    ["Stack", state.stack.map((entry) => entry.id)],
    ...state.players.flatMap((player): [string, ObjectId[]][] => [
      ["Hand", player.hand],
      ["Library", player.library],
      ["Graveyard", player.graveyard],
    ]),
  ];
  return lists.filter(([, ids]) => ids.includes(id)).map(([zone]) => zone);
}

function expectConsistent(state: GameState) {
  for (const object of Object.values(state.objects)) {
    expect(listsHolding(state, object.id), `${object.name} (${object.id})`).toEqual([object.zone]);
  }
}

describe("gallery scenarios", () => {
  it("start from a board whose zone lists match every card's zone", () => {
    expectConsistent(galleryBoard());
  });

  it("shows Elvish Visionary's printed enters trigger", () => {
    const state = galleryBoard();
    for (const batch of GALLERY_SCENARIOS.enterWithTrigger.batches) batch(state);

    const [entry] = state.stack;
    expect(state.objects[entry.source_id].name).toBe("Elvish Visionary");
    expect(entry.kind.type === "TriggeredAbility" && entry.kind.data.description).toBe(
      "When this creature enters, draw a card.",
    );
  });

  it("stamps the cast and resolve story's cast and battlefield entry like the engine", () => {
    const state = galleryBoard();
    const stackState = structuredClone(state);
    const castEvents = GALLERY_SCENARIOS.castAndResolve.batches[0](stackState);
    const cast = castEvents.find((event) => event.type === "SpellCast");
    const elves = Object.values(stackState.objects).find((object) => object.name === "Llanowar Elves")!;
    expect(cast?.type === "SpellCast" && cast.data.cast_incarnation).toBe(elves.incarnation);
    expect(elves.incarnation).toBe((state.objects[elves.id].incarnation ?? 0) + 1);

    const resolvedState = structuredClone(stackState);
    const resolveEvents = GALLERY_SCENARIOS.castAndResolve.batches[1](resolvedState);
    const move = resolveEvents.find((event) => event.type === "ZoneChanged");
    const landed = resolvedState.objects[elves.id];
    expect(landed.zone).toBe("Battlefield");
    expect(landed.incarnation).toBe((elves.incarnation ?? 0) + 1);
    expect(move?.type === "ZoneChanged" && move.data.record?.entered_incarnation).toBe(landed.incarnation);
  });

  it("stamps the played land story's entry incarnation and origin", () => {
    const state = galleryBoard();
    const forest = Object.values(state.objects).find((object) => object.name === "Forest" && object.zone === "Hand")!;
    const next = structuredClone(state);
    const events = GALLERY_SCENARIOS.playLand.batches[0](next);
    const move = events.find((event) => event.type === "ZoneChanged");
    const landed = next.objects[forest.id];
    expect(landed.zone).toBe("Battlefield");
    expect(landed.played_from_zone).toBe("Hand");
    expect(landed.incarnation).toBe((forest.incarnation ?? 0) + 1);
    expect(move?.type === "ZoneChanged" && move.data.record?.entered_incarnation).toBe(landed.incarnation);
  });

  it.each(Object.entries(GALLERY_SCENARIOS))("%s keeps every card in exactly its zone's list after each update", (_, scenario) => {
    let state = galleryBoard();
    for (const batch of scenario.batches) {
      const next = structuredClone(state);
      const events = batch(next);
      expect(events.length).toBeGreaterThan(0);
      expectConsistent(next);
      state = next;
    }
  });
});

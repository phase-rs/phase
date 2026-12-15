import { describe, expect, it } from "vitest";
import type { DraftCardInstance } from "../../../adapter/draft-adapter";
import { createDraftWorkspaceState } from "../workspace/workspacePlacement";
import {
  addVirtualBasic,
  makeVirtualBasicInstanceId,
  namesOnlySideboard,
  projectDeckNames,
  projectWorkspacePartition,
  projectWorkspaceRegistration,
  projectWorkspaceSubmission,
  registeredWorkspace,
  removeVirtualBasic,
} from "../workspace/workspaceProjection";
import type { DraftWorkspaceState } from "../workspace/types";

function card(instanceId: string, name: string): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: "TST",
    collector_number: instanceId,
    rarity: "common",
    colors: [],
    cmc: 1,
    type_line: "Card",
  };
}

describe("workspace projection", () => {
  it("projects_only_deck_instances_and_stable_virtual_basics", () => {
    const pool = [card("second", "Second"), card("first", "First")];
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        first: { zone: "deck", row: 8, column: 4, order: 0 },
        second: { zone: "sideboard", row: 0, column: 0, order: 0 },
        stale: { zone: "deck", row: 0, column: 0, order: 1 },
        "workspace-basic:token": { zone: "deck", row: 0, column: 0, order: 2 },
        "workspace-basic:side": { zone: "sideboard", row: 0, column: 0, order: 0 },
      },
      virtualBasics: [
        { instanceId: "workspace-basic:token", name: "Island" },
        { instanceId: "workspace-basic:side", name: "Plains" },
      ],
    };

    expect(makeVirtualBasicInstanceId("token")).toBe("workspace-basic:token");
    expect(projectDeckNames(state, pool)).toEqual(["First", "Island"]);
    expect(projectDeckNames(state, [...pool].reverse())).toEqual(["First", "Island"]);
  });

  it("aligns physical copies and virtual basics with the submitted names", () => {
    const corpsePair = { set_code: "ISD", collector_number: "126" };
    const forestPair = { set_code: "OTJ", collector_number: "276" };
    const finish = { foil: "standard" };
    const ordinary = { ...card("ordinary", "Walking Corpse"), ...corpsePair, printing: corpsePair };
    const opened = { ...ordinary, instance_id: "foil", printing: { ...corpsePair, finish } };
    const forest = { ...card("forest", "Forest"), ...forestPair, printing: { ...forestPair, finish } };
    let state = createDraftWorkspaceState();
    state.placements = {
      foil: { zone: "deck", row: 1, column: 0, order: 0 },
      ordinary: { zone: "sideboard", row: 0, column: 0, order: 0 },
      forest: { zone: "deck", row: 0, column: 0, order: 0 },
    };
    const pool = [ordinary, opened, forest];
    state = addVirtualBasic(state, pool, { instanceId: "workspace-basic:forest", name: "Forest" });
    expect(projectWorkspaceSubmission(state, pool)).toEqual({
      mainDeck: ["Walking Corpse", "Forest", "Forest"],
      mainCopySelection: ["foil", "forest", null],
      sideboard: ["Walking Corpse"],
    });
  });

  it("adds virtual basics with stable identities and deterministic default order", () => {
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        deck: { zone: "deck", row: 0, column: 0, order: 4 },
        ignored: { zone: "sideboard", row: 0, column: 0, order: 99 },
      },
    };
    const basic = { instanceId: makeVirtualBasicInstanceId("uuid"), name: "Forest" };

    const added = addVirtualBasic(state, [card("deck", "Spell")], basic);
    expect(added.virtualBasics).toEqual([basic]);
    expect(added.placements[basic.instanceId]).toEqual({
      zone: "deck", row: 0, column: 0, order: 5,
    });
    expect(addVirtualBasic(added, [], basic)).toBe(added);
    expect(addVirtualBasic(state, [card(basic.instanceId, "Collision")], basic)).toBe(state);
  });

  it("removes a virtual basic and its placement together", () => {
    const basic = { instanceId: makeVirtualBasicInstanceId("remove"), name: "Swamp" };
    const added = addVirtualBasic(createDraftWorkspaceState(), [], basic);
    const removed = removeVirtualBasic(added, basic.instanceId);

    expect(removed.virtualBasics).toEqual([]);
    expect(removed.placements).not.toHaveProperty(basic.instanceId);
    expect(removeVirtualBasic(removed, basic.instanceId)).toBe(removed);
  });

  it("rejects empty and colliding virtual identities", () => {
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { occupied: { zone: "deck", row: 0, column: 0, order: 0 } },
    };
    expect(addVirtualBasic(state, [], { instanceId: "", name: "Island" })).toBe(state);
    expect(addVirtualBasic(state, [], { instanceId: "new", name: "" })).toBe(state);
    expect(addVirtualBasic(state, [], { instanceId: "occupied", name: "Island" })).toBe(state);
  });
});
// CR 100.4b: a deck registered by name. A main-deck name accounts for a
// drafted copy of its card first, so an added Forest beside a drafted Forest
// left in the Pool registers as the drafted one.
describe("the names-only registration", () => {
  const pool = [card("forest", "Forest"), card("bear-1", "Bear"), card("bear-2", "Bear")];
  const workspace: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: {
      forest: { zone: "sideboard", row: 0, column: 0, order: 0 },
      "bear-1": { zone: "deck", row: 0, column: 0, order: 0 },
      "bear-2": { zone: "sideboard", row: 0, column: 0, order: 1 },
      "added-forest": { zone: "deck", row: 0, column: 1, order: 0 },
      "added-island": { zone: "deck", row: 0, column: 1, order: 1 },
      "staged-ruins": { zone: "sideboard", row: 0, column: 0, order: 2 },
    },
    virtualBasics: [
      { instanceId: "added-forest", name: "Forest" },
      { instanceId: "added-island", name: "Island" },
      { instanceId: "staged-ruins", name: "Academy Ruins" },
    ],
  };

  it("subtracts the main deck from the drafted pool by name", () => {
    expect(namesOnlySideboard(["Forest", "Bear", "Bear"], ["Bear", "Forest", "Island"])).toEqual(["Bear"]);
    expect(projectWorkspaceRegistration(workspace, pool, "names"))
      .toEqual({ mainDeck: ["Bear", "Forest", "Island"], sideboard: ["Bear"] });
    // The exact-copy registration keeps the drafted Forest it was given.
    expect(projectWorkspaceRegistration(workspace, pool, "exact-copies"))
      .toEqual({ mainDeck: ["Bear", "Forest", "Island"], sideboard: ["Forest", "Bear"] });
  });

  it("arranges the registered workspace as its registration reads it", () => {
    const names = registeredWorkspace(workspace, pool, "names");
    // The drafted Forest takes the added Forest's Deck seat; the staged Ruins is gone.
    expect(names.placements.forest).toEqual(workspace.placements["added-forest"]);
    expect(names.virtualBasics).toEqual([{ instanceId: "added-island", name: "Island" }]);
    const partition = projectWorkspacePartition(names, pool);
    expect([...partition.mainDeck].sort()).toEqual(["Bear", "Forest", "Island"]);
    expect(partition.sideboard).toEqual(namesOnlySideboard(pool.map(({ name }) => name), partition.mainDeck));

    const exact = registeredWorkspace(workspace, pool, "exact-copies");
    expect(exact.placements.forest).toEqual(workspace.placements.forest);
    expect(exact.virtualBasics.map(({ name }) => name)).toEqual(["Forest", "Island"]);
  });
});

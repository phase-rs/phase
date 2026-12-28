import { expect } from "vitest";
import type { ChoicePresentation, WaitingFor } from "../types";
import type { ViewerInteraction } from "../generated/interaction";
import buyback from "./buyback-choices.json";
import offspring from "./offspring-choices.json";
import { kickerCases, kickerProjection } from "./kickerFixture";

const frames = { ...buyback, ...offspring };
type DeclarationFrame = keyof typeof frames;
type OptionalWait = Extract<WaitingFor, { type: "OptionalCostChoice" }>;

// Both capture tests record the chooser and the other seat, including legacy-only decisions.
export function capturedDeclaration(name: DeclarationFrame = "Capsize") {
  const { viewers, chooser, wait } = frames[name];
  const actor = viewers[chooser] as { choice_presentation?: ChoicePresentation };
  const frame = frames[name];
  const interaction = "interaction" in frame ? frame.interaction as unknown as ViewerInteraction : undefined;
  if (name === "Force" || name === "RedactedFireblast" || (name.startsWith("Cast") && name !== "CastLocal")
    || name.startsWith("Teamwork") || name.startsWith("Conspire") || name.startsWith("Bargain") || name.startsWith("Casualty")) {
    expect(interaction?.authorizedSubmitters).toEqual([chooser]);
    expect(interaction?.canSubmit).toBe(true);
    expect(interaction?.opportunities).toHaveLength(1);
    const id = interaction!.opportunities[0].interactionId;
    expect(id).toBeTruthy();
    if (actor.choice_presentation) expect(actor.choice_presentation.interaction_id).toBe(id);
  }
  return structuredClone({ interaction, view: actor.choice_presentation, wait: wait as unknown as OptionalWait });
}

export const declarationCases = [...kickerCases, ...Object.keys(frames) as DeclarationFrame[]];
function isDeclarationFrame(name: typeof declarationCases[number]): name is DeclarationFrame {
  return Object.hasOwn(frames, name);
}

export function protocolDeclaration(prior: boolean, current: "Teamwork" | "Conspire") {
  return capturedDeclaration(prior ? "CasualtyJoin" : current);
}

const handExiles = [
  ["CastMantra", "White", 1, null], ["CastSunscour", "White", 2, null],
  ["CastUnmask", "Black", 1, null], ["CastSpike", "Black", 2, null],
  ["CastRowan", "Red", 1, 1], ["CastFury", "Red", 2, null],
  ["CastDryad", "Green", 1, null], ["CastRider", "Green", 2, null],
  ["CastTwo", "Blue", 2, null],
] as const;

export const actionFrames = [
  "Force", "CastDelegated", "CastGuest", "CastFirst", "CastGrant", "CastLife",
  ...handExiles.map(([key]) => key),
  "CastSuns", "CastEnergy", "CastEvidence", "CastWaiver", "CastOther", "RedactedFireblast",
  "Teamwork", "TeamworkDelegated", "TeamworkHidden", "Conspire", "ConspireDelegated", "ConspireHidden",
  "Casualty", "CasualtyJoin", "CasualtyLight", "CasualtyDelegated", "CasualtyHidden",
  "Bargain", "BargainTorch", "BargainDelegated", "BargainHidden",
  "Repeat", "Squad", "SquadAgain", "Replicate", "ReplicateAgain",
  "Arco0", "Arco1", "Arco2", "Spree0", "Spree1", "Spree2",
  "Pyro0", "Pyro1", "Pyro2", "Leap0", "Leap1", "Leap2",
] as const satisfies readonly DeclarationFrame[];

export function declarationProjection(name: typeof declarationCases[number]) {
  if (!isDeclarationFrame(name)) return kickerProjection(name);
  const { view } = capturedDeclaration(name);
  const { viewers, chooser } = frames[name];
  const once = name.startsWith("Bargain") && name !== "BargainHidden" ? "Bargain" : ["Agate", "AgateCitadel", "AgateOwner", "AgateDelegated", "AgateLocal", "AgateRecast",
    "Augur", "Finch", "Vine"].includes(name) ? "Offspring"
    : ["Capsize", "MindGames", "Citadel", "Controlled", "Unbound"].includes(name) ? "Buyback" : undefined;
  const repeat = [
    ["Repeat", "Squad", "Replicate", "Arco0", "Pyro0", "Spree0", "Leap0"],
    ["SquadAgain", "ReplicateAgain", "Arco1", "Pyro1", "Spree1", "Leap1"],
    ["Arco2", "Pyro2", "Spree2", "Leap2"],
  ].findIndex((group) => group.includes(name));
  if (name === "Force" || name.startsWith("Cast")) {
    const exile = handExiles.find(([key]) => key === name);
    const alternative = name === "CastGrant" ? { type: "Mana", cost: { type: "Cost", generic: 0, shards: [] } }
      : name === "CastLife" ? { type: "Life", amount: 4 }
      : name === "CastSuns" ? { type: "Mana", cost: { type: "Cost", generic: 0, shards: ["White", "Blue", "Black", "Red", "Green"] } }
      : name === "CastEnergy" ? { type: "Energy", amount: 8 }
      : name === "CastEvidence" ? { type: "CollectEvidence", amount: 10 }
      : exile ? { type: "ExileFromHand", color: exile[1], count: exile[2], life: exile[3] }
      : name === "CastWaiver" ? { type: "WithoutPayingManaCost" }
      : name === "CastOther" ? null
      : { type: "ExileFromHand", color: "Blue", count: 1, life: 1 };
    expect(view?.question).toEqual({
      type: "ChooseCastingCost", alternative,
      otherwise: { type: name === "CastFirst" ? "NextAlternative" : "ManaCost" },
      caster: name === "CastDelegated" ? { type: "Player", id: 0 } : { type: "You" },
    });
    expect(viewers[1 - chooser]).toEqual({});
  } else if (name.startsWith("Teamwork") && name !== "TeamworkHidden") {
    const power = name === "Teamwork" ? 4 : name === "TeamworkBeast" ? 1 : name === "TeamworkHeroes" ? 5 : name === "TeamworkHeroic" ? 3 : 2;
    expect(view?.question).toEqual({ type: "PayKeywordCost", family: { type: "Once", cost: { type: "Teamwork", power } } });
  } else if (name.startsWith("Conspire") && name !== "ConspireHidden") {
    expect(view?.question).toEqual({ type: "PayKeywordCost", family: { type: "Once", cost: { type: "Conspire" } } });
  } else if (name.startsWith("Casualty") && name !== "CasualtyHidden") {
    const power = ["Casualty", "CasualtyChat", "CasualtyOwner", "CasualtyDelegated"].includes(name)
      ? 1 : ["CasualtyProfits", "CasualtyShipment"].includes(name) ? 3 : 2;
    expect(view?.question).toEqual({ type: "PayKeywordCost", family: { type: "Once", cost: { type: "Casualty", power } } });
  } else if (once || repeat >= 0) {
    const keyword = ["Repeat", "Squad", "SquadAgain", "Arco0", "Arco1", "Arco2"].includes(name) ? "Squad" : "Replicate";
    const family = once ? { type: "Once", cost: { type: once } }
      : { type: "Repeatable", keyword, declared: repeat, next_total: repeat + 1 };
    expect(view?.question).toMatchObject({ type: "PayKeywordCost", family });
  } else expect(view).toBeUndefined();
  return {
    chooser,
    deriveChoice: (seat: number) => structuredClone(viewers[seat]),
    expectChoice: (state: unknown, authorized: boolean) => {
      if (authorized && view) expect(state).toHaveProperty("derived.choice_presentation", view);
      else expect(state).not.toHaveProperty("derived.choice_presentation");
    },
  };
}

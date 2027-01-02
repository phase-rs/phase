import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject, WaitingFor } from "../../../adapter/types.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CastingVariantModal } from "../CastingVariantModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

const normalRightAction: GameAction = {
  type: "ChooseCastingVariant",
  data: { index: 1 },
};
const fuseAction: GameAction = {
  type: "ChooseCastingVariant",
  data: { index: 2 },
};

function castingVariantState(player = 0) {
  const breaking = gameObjectFactory
    .sorcery()
    .inHand()
    .withId(157)
    .named("Breaking")
    .withCost(["Blue", "Black"])
    .build();
  const splitCard: GameObject = {
    ...breaking,
    back_face: {
      name: "Entering",
      power: null,
      toughness: null,
      mana_cost: { type: "Cost", shards: ["Black", "Red"], generic: 4 },
      card_types: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
      keywords: [],
      abilities: [],
      color: ["Black", "Red"],
    },
  };
  const waitingFor: WaitingFor = {
    type: "CastingVariantChoice",
    data: {
      player,
      object_id: splitCard.id,
      card_id: splitCard.card_id,
      options: [
        {
          variant: { type: "Normal" },
          face: "Left",
          mana_cost: { type: "Cost", shards: ["Blue", "Black"], generic: 0 },
        },
        {
          variant: { type: "Normal" },
          face: "Right",
          mana_cost: { type: "Cost", shards: ["Black", "Red"], generic: 4 },
        },
        {
          variant: { type: "Fuse" },
          face: "Left",
          mana_cost: {
            type: "Cost",
            shards: ["Blue", "Black", "Black", "Red"],
            generic: 4,
          },
        },
      ],
    },
  };

  return gameStateFactory
    .withPlayers(0, 1)
    .withObjects(splitCard)
    .waitingFor(waitingFor)
    .build();
}

describe("CastingVariantModal", () => {
  afterEach(cleanup);

  it("renders engine-authorized split tuples with raw faces and translated variant labels", () => {
    const gameState = castingVariantState();
    setGameStoreForTest({
      gameState,
      legalActions: [normalRightAction, fuseAction],
    });

    render(<CastingVariantModal />);

    expect(
      screen.queryByRole("button", { name: /Cast Normally Breaking/ }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Cast Normally Entering/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Cast with Fuse Breaking/ })).toBeInTheDocument();
  });

  it("dispatches the exact engine-issued right-half action", () => {
    const dispatch = dispatchActionMock.mockClear();
    setGameStoreForTest({
      gameState: castingVariantState(),
      legalActions: [normalRightAction, fuseAction],
    });

    render(<CastingVariantModal />);

    fireEvent.click(screen.getByRole("button", { name: /Cast Normally Entering/ }));
    expect(dispatch).toHaveBeenNthCalledWith(1, normalRightAction);
  });

  it("does not render for another player's casting-variant prompt", () => {
    const gameState = castingVariantState(1);
    setGameStoreForTest({ gameState, legalActions: [normalRightAction, fuseAction] });

    render(<CastingVariantModal />);

    expect(screen.queryByRole("heading", { name: "Choose Cast" })).not.toBeInTheDocument();
  });

  it("labels the beam me up option", () => {
    const frontier = gameObjectFactory
      .sorcery()
      .inGraveyard()
      .withId(77)
      .named("Final Frontier")
      .withCost(["Green"])
      .build();
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: {
        player: 0,
        object_id: frontier.id,
        card_id: frontier.card_id,
        options: [
          {
            variant: { type: "BeamMeUp" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Green"], generic: 1 },
          },
        ],
      },
    };
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(frontier)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [{ type: "ChooseCastingVariant", data: { index: 0 } }],
    });

    render(<CastingVariantModal />);

    expect(
      screen.getByRole("button", { name: /Cast with Beam me up Final Frontier/ }),
    ).toBeInTheDocument();
  });

  // CR 601.2f-h: a menu option that pays an alternative cost with a non-mana
  // part (Tenacious Underdog's Blitz: "{2}{B}{B}, Pay 2 life") shows that part,
  // exactly as the engine provides it; an option without one shows none.
  it("renders the engine-provided non-mana part of an option's cost", () => {
    const underdog = gameObjectFactory
      .creature()
      .inGraveyard()
      .withId(42)
      .named("Tenacious Underdog")
      .withCost(["Black"])
      .build();
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: {
        player: 0,
        object_id: underdog.id,
        card_id: underdog.card_id,
        options: [
          {
            variant: { type: "Escape" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Black"], generic: 1 },
          },
          {
            variant: { type: "Blitz" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Black", "Black"], generic: 2 },
            additional_cost: { type: "PayLife", amount: { type: "Fixed", value: 2 } },
          },
        ],
      },
    };
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(underdog)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [
        { type: "ChooseCastingVariant", data: { index: 0 } },
        { type: "ChooseCastingVariant", data: { index: 1 } },
      ],
    });

    render(<CastingVariantModal />);

    const blitz = screen.getByRole("button", { name: /Cast with Blitz/ });
    expect(blitz).toHaveTextContent("+ Pay 2 life");
    const escape = screen.getByRole("button", { name: /Escape/ });
    expect(escape).not.toHaveTextContent("Pay");
  });

  // CR 702.196a: Open Communications' beam me up option returns a creature.
  it("names the return cost of the beam me up option", () => {
    const communications = gameObjectFactory
      .sorcery()
      .inGraveyard()
      .withId(78)
      .named("Open Communications")
      .withCost(["Blue"])
      .build();
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: {
        player: 0,
        object_id: communications.id,
        card_id: communications.card_id,
        options: [
          {
            variant: { type: "BeamMeUp" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Blue"], generic: 2 },
            additional_cost: {
              type: "ReturnToHand",
              count: 1,
              filter: {
                type: "Typed",
                type_filters: ["Creature"],
                controller: "You",
                properties: [{ type: "CanBeBeamedUp" }],
              },
            },
          },
        ],
      },
    };
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(communications)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [{ type: "ChooseCastingVariant", data: { index: 0 } }],
    });

    render(<CastingVariantModal />);

    const beam = screen.getByRole("button", { name: /Cast with Beam me up/ });
    expect(beam).toHaveTextContent("+ Return a creature you control to its owner's hand");
    expect(beam).not.toHaveTextContent("permanent");
  });

  // CR 702.103a + CR 601.2h: Detective's Phoenix's Bestow option shows its
  // "Collect evidence 6" with the engine-provided threshold.
  it("renders the engine-provided collect-evidence threshold of a bestow option", () => {
    const phoenix = gameObjectFactory
      .creature()
      .inGraveyard()
      .withId(43)
      .named("Detective's Phoenix")
      .withCost(["Red"], 2)
      .build();
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: {
        player: 0,
        object_id: phoenix.id,
        card_id: phoenix.card_id,
        options: [
          {
            variant: { type: "Escape" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Red"], generic: 2 },
          },
          {
            variant: { type: "Bestow" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
            additional_cost: { type: "CollectEvidence", amount: 6 },
          },
        ],
      },
    };
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(phoenix)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [
        { type: "ChooseCastingVariant", data: { index: 0 } },
        { type: "ChooseCastingVariant", data: { index: 1 } },
      ],
    });

    render(<CastingVariantModal />);

    expect(screen.getByRole("button", { name: /Cast with Bestow/ })).toHaveTextContent(
      "+ Collect evidence 6",
    );
  });

  // CR 601.2a + CR 601.2b: each option names the graveyard permission it is
  // announced under, from the engine's authority, and shows that permission's
  // terms. The source's name is the viewer's filtered object: a face-down
  // source shows only its redacted name.
  it("renders the announced permission and its terms from the engine", () => {
    const decoy = gameObjectFactory
      .creature()
      .inGraveyard()
      .withId(50)
      .named("Riveteers Decoy")
      .withCost(["Green"], 1)
      .build();
    const muldrotha = gameObjectFactory.creature().withId(51).named("Muldrotha, the Gravetide").build();
    const hidden = gameObjectFactory.creature().withId(52).named("Face-down Permanent").build();
    const authority = (source: number, extra: boolean) => ({
      announcement: {
        permission: { source, grant: { type: "Static" as const, index: 0 } },
        grant_digest: "fedcba9876543210",
        ...(extra ? {} : { slot_type: "Creature" as const }),
      },
      frequency: extra ? ("OncePerTurn" as const) : ("OncePerTurnPerPermanentType" as const),
      ...(extra
        ? {
            extra_cost: {
              cost: { type: "PayLife" as const, amount: { type: "Fixed" as const, value: 1 } },
              mode: "Additional" as const,
            },
            enters_with_counter: "finality",
          }
        : {}),
    });
    const options = [
      {
        variant: { type: "Blitz" as const },
        face: "Current" as const,
        mana_cost: { type: "Cost" as const, shards: ["Green" as const], generic: 3 },
        authority: authority(muldrotha.id, false),
      },
      {
        variant: { type: "Blitz" as const },
        face: "Current" as const,
        mana_cost: { type: "Cost" as const, shards: ["Green" as const], generic: 3 },
        authority: authority(hidden.id, true),
      },
    ];
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: { player: 0, object_id: decoy.id, card_id: decoy.card_id, options },
    };
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(decoy, muldrotha, hidden)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [
        { type: "ChooseCastingVariant", data: { index: 0 } },
        { type: "ChooseCastingVariant", data: { index: 1 } },
      ],
    });

    render(<CastingVariantModal />);

    const [viaMuldrotha, viaHidden] = screen.getAllByRole("button", { name: /Cast with Blitz/ });
    expect(viaMuldrotha).toHaveTextContent("via Muldrotha, the Gravetide");
    expect(viaMuldrotha).toHaveTextContent("uses its Creature slot");
    expect(viaHidden).toHaveTextContent("via Face-down Permanent");
    expect(viaHidden).toHaveTextContent("+ Pay 1 life");
    expect(viaHidden).toHaveTextContent("enters with a finality counter");
    expect(viaHidden).toHaveTextContent("once this turn");
    // The option carries identity and terms only: no names, no definitions.
    for (const option of options) {
      const wire = JSON.stringify(option.authority);
      expect(wire).not.toContain("name");
      expect(wire.length).toBeLessThan(400);
    }
  });

  // CR 601.2a + CR 601.2b: a top-of-library cast admitted by two permissions
  // with different terms (Bolas's Citadel's life payment; Assemble the
  // Players' "Once each turn, you may cast a creature spell with power 2 or
  // less from the top of your library.") names each option's permission.
  it("renders the announced top-of-library permission and its frequency", () => {
    const bears = gameObjectFactory
      .creature()
      .inLibrary()
      .withId(60)
      .named("Grizzly Bears")
      .withCost(["Green"], 1)
      .build();
    const citadel = gameObjectFactory.artifact().withId(61).named("Bolas's Citadel").build();
    const assemble = gameObjectFactory
      .enchantment()
      .withId(62)
      .named("Assemble the Players")
      .build();
    const waitingFor: WaitingFor = {
      type: "CastingVariantChoice",
      data: {
        player: 0,
        object_id: bears.id,
        card_id: bears.card_id,
        options: [
          {
            variant: { type: "Normal" },
            face: "Current",
            mana_cost: { type: "Cost", shards: [], generic: 0 },
            additional_cost: { type: "PayLife", amount: { type: "Fixed", value: 2 } },
            library_permission: {
              spell_id: bears.id,
              source: citadel.id,
              frequency: "Unlimited",
              alt_cost: {
                type: "PayLife",
                amount: { type: "Fixed", value: 2 },
              },
            },
          },
          {
            variant: { type: "Normal" },
            face: "Current",
            mana_cost: { type: "Cost", shards: ["Green"], generic: 1 },
            library_permission: {
              spell_id: bears.id,
              source: assemble.id,
              frequency: "OncePerTurn",
            },
          },
        ],
      },
    };
    const dispatch = dispatchActionMock.mockClear();
    setGameStoreForTest({
      gameState: gameStateFactory
        .withPlayers(0, 1)
        .withObjects(bears, citadel, assemble)
        .waitingFor(waitingFor)
        .build(),
      legalActions: [
        { type: "ChooseCastingVariant", data: { index: 0 } },
        { type: "ChooseCastingVariant", data: { index: 1 } },
      ],
    });

    render(<CastingVariantModal />);

    const [viaCitadel, viaAssemble] = screen.getAllByRole("button", { name: /Cast Normally/ });
    expect(viaCitadel).toHaveTextContent("via Bolas's Citadel");
    expect(viaCitadel).toHaveTextContent("+ Pay 2 life");
    expect(viaCitadel).not.toHaveTextContent("once this turn");
    expect(viaAssemble).toHaveTextContent("via Assemble the Players");
    expect(viaAssemble).toHaveTextContent("once this turn");

    fireEvent.click(viaAssemble);
    expect(dispatch).toHaveBeenNthCalledWith(1, {
      type: "ChooseCastingVariant",
      data: { index: 1 },
    });
  });
});


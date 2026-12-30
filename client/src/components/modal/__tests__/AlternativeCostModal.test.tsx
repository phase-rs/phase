import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  AlternativeAdditionalCostDescription,
  GameAction,
  GameObject,
  ManaCost,
  ResolutionCastCost,
  WaitingFor,
} from "../../../adapter/types.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { AlternativeCostModal } from "../AlternativeCostModal.tsx";

const dispatchMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchMock,
}));

const RED_COST: ManaCost = { type: "Cost", shards: ["Red"], generic: 0 };

function makeObject(id: number, name: string): GameObject {
  return buildGameObjectWithCoreTypes(["Sorcery"], {
    id,
    card_id: id,
    zone: "Hand",
    name,
    mana_cost: RED_COST,
    color: ["Red"],
    base_color: ["Red"],
    timestamp: 1,
    entered_battlefield_turn: null,
  });
}

type AltKeyword = Extract<
  WaitingFor,
  { type: "AlternativeCastChoice" }
>["data"]["keyword"]["type"];

function setSpectacleChoice(
  keyword: AltKeyword,
  alternativeAdditionalCostDescription: AlternativeAdditionalCostDescription | null = null,
  legalActions: GameAction[] = [],
  resolutionCost?: ResolutionCastCost,
) {
  const waitingFor: WaitingFor = {
    type: "AlternativeCastChoice",
    data: {
      player: 0,
      object_id: 52,
      card_id: 52,
      keyword: { type: keyword },
      normal_cost: { type: "Cost", shards: ["Red"], generic: 3 },
      alternative_cost: RED_COST,
      alternative_additional_cost: null,
      alternative_additional_cost_description: alternativeAdditionalCostDescription,
      resolution_cost: resolutionCost,
    },
  };

  const gameState = buildGameState({
    active_player: 0,
    objects: buildObjectMap(makeObject(52, "Light Up the Stage")),
    priority_player: 0,
    turn_decision_controller: 0,
    waiting_for: waitingFor,
  });

  useGameStore.setState({
    gameState,
    waitingFor,
    legalActions,
    gameMode: "ai",
  });
}

describe("AlternativeCostModal", () => {
  beforeEach(() => {
    dispatchMock.mockReset();
    dispatchMock.mockResolvedValue(undefined);
    usePreferencesStore.setState({ language: "en" });
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.setState({ language: "en" });
  });

  // Regression for issue #2939: the engine emits `keyword.type === "Spectacle"`
  // for Light Up the Stage, but the modal's keyword switch did not handle it and
  // returned `undefined`, which threw on `copy.eyebrow` and black-screened the
  // client. The Spectacle case must now render without throwing.
  it("renders the Spectacle alternative-cost prompt without crashing", () => {
    setSpectacleChoice("Spectacle");

    expect(() => render(<AlternativeCostModal />)).not.toThrow();

    expect(screen.getByText("Spectacle")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Cast with Spectacle/ }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Cast Normally/ }),
    ).toBeInTheDocument();
  });

  it("dispatches the Alternative choice when the Spectacle button is clicked", () => {
    setSpectacleChoice("Spectacle");
    render(<AlternativeCostModal />);

    fireEvent.click(screen.getByRole("button", { name: /Cast with Spectacle/ }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseAlternativeCast",
      data: { choice: { type: "Alternative" } },
    });

    fireEvent.click(screen.getByRole("button", { name: /Cast Normally/ }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseAlternativeCast",
      data: { choice: { type: "Normal" } },
    });
  });

  it("renders and dispatches More Than Meets the Eye through AlternativeCastChoice", () => {
    setSpectacleChoice("MoreThanMeetsTheEye");
    render(<AlternativeCostModal />);

    expect(screen.getByText("More Than Meets the Eye")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Cast Converted/ }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseAlternativeCast",
      data: { choice: { type: "Alternative" } },
    });

    fireEvent.click(screen.getByRole("button", { name: /Cast Normally/ }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseAlternativeCast",
      data: { choice: { type: "Normal" } },
    });
  });

  // The other engine `AlternativeCastKeyword` variants that the FE switch had
  // also been missing must likewise render without throwing.
  it.each<AltKeyword>([
    "Emerge",
    "Impending",
    "Prototype",
    "Prowl",
    "Surge",
  ])(
    "renders the %s prompt without crashing",
    (keyword) => {
      setSpectacleChoice(keyword);
      expect(() => render(<AlternativeCostModal />)).not.toThrow();
      expect(
        screen.getByRole("button", { name: /Cast Normally/ }),
      ).toBeInTheDocument();
    },
  );

  it("closes with CancelCast when the engine issues it", () => {
    const cancelAction: GameAction = { type: "CancelCast" };
    setSpectacleChoice("Prototype", null, [cancelAction]);
    render(<AlternativeCostModal />);

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(dispatchMock).toHaveBeenCalledWith(cancelAction);
  });

  it("offers no way to close without an engine-issued CancelCast", () => {
    setSpectacleChoice("Prototype");
    render(<AlternativeCostModal />);

    expect(screen.getByRole("button", { name: /Cast with Prototype/ })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Close" })).not.toBeInTheDocument();
  });

  it("describes the prototyped form without promising a payment", () => {
    setSpectacleChoice("Prototype");
    render(<AlternativeCostModal />);

    const subtitle = screen.getByText(/as a prototyped spell/);
    expect(subtitle).toHaveTextContent(/smaller mana cost, power, and toughness/);
    expect(subtitle).not.toHaveTextContent(/\bpay\b/i);
  });

  // The mana cost on each button describes the form; the text after it says what the
  // player pays (CR 118.9).
  it.each<[string, ResolutionCastCost, RegExp]>([
    ["nothing", { type: "Free" }, /\(without paying its mana cost\)/],
    ["its mana cost", { type: "FullCost" }, /\(pay its mana cost\)/],
    [
      "life",
      {
        type: "Alternative",
        cost: { type: "PayLife", amount: { type: "Ref", qty: { type: "SelfManaValue" } } },
      },
      /\(paying life equal to its mana value instead of its mana cost\)/,
    ],
  ])("says that a cast made during a resolution costs %s", (_label, cost, payment) => {
    setSpectacleChoice("Prototype", null, [], cost);
    render(<AlternativeCostModal />);

    expect(screen.queryByText("Choose Casting Cost")).not.toBeInTheDocument();
    expect(screen.getByText("Cast Light Up the Stage?")).toBeInTheDocument();
    // {3}{R} is the card's own mana cost, {R} the prototyped form's.
    for (const [form, symbols] of [
      [/Cast Normally/, ["3", "R"]],
      [/Cast with Prototype/, ["R"]],
    ] as const) {
      const button = screen.getByRole("button", { name: form });
      expect(within(button).getAllByRole("img").map((symbol) => symbol.getAttribute("alt")))
        .toEqual(symbols);
      expect(button).toHaveTextContent(payment);
    }
  });

  it("shows only the two costs for a cast from hand", () => {
    setSpectacleChoice("Prototype");
    render(<AlternativeCostModal />);

    expect(screen.getByText("Choose Casting Cost")).toBeInTheDocument();
    expect(screen.queryByText(/\((without paying|pay|paying) /)).not.toBeInTheDocument();
  });

  it("renders Emerge's engine-provided sacrifice description", () => {
    setSpectacleChoice("Emerge", {
      type: "EmergeSacrifice",
      quality: { type: "Artifact" },
    });
    render(<AlternativeCostModal />);

    expect(screen.getByText(/sacrificing an artifact/i)).toBeInTheDocument();
  });

  it("localizes Emerge's typed sacrifice quality", async () => {
    usePreferencesStore.setState({ language: "es" });
    setSpectacleChoice("Emerge", {
      type: "EmergeSacrifice",
      quality: { type: "Artifact" },
    });
    render(<AlternativeCostModal />);

    await waitFor(() => {
      expect(screen.getByText(/sacrificando un artefacto/i)).toBeInTheDocument();
    });
  });
});

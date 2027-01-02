import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import init, { evaluate_deck_compatibility_js, load_card_database } from "@wasm/engine";

import { CardSupportBadge } from "../../components/draft/CardSupportBadge";
import { CardInspector } from "../../components/draft/workspace/CardInspector";
import { DeckTextList } from "../../components/draft/workspace/DeckTextList";
import { OWNS_TAP_ATTRIBUTE } from "../../hooks/useLongPress";
import { integrationCardsExist, readIntegrationCardsJson } from "../../test/helpers/integrationCards";

/**
 * End-to-end draft card support lookup and UI rendering against the real WASM
 * engine (`evaluate_deck_compatibility_js`). Verifies that:
 * - Agent of Acquisitions (unimplemented draft clauses) is reported unsupported
 *   with its census gap reason, and that reason renders in both
 *   `CardSupportBadge` and `CardInspector`;
 * - Weight Room // Moldering Gym (composite Room spelling whose Weight Room door
 *   is flagged in `confirmed-misparses.toml` while Moldering Gym is supported)
 *   resolves via `entry_names` and renders its real engine gap text in
 *   `CardSupportBadge` and the phone drawer's `DeckTextList (rowAction="button")`;
 * - Shock (and Cogwork Librarian when full `public/card-data.json` is present)
 *   are reported supported with no warning badge.
 *
 * Integration lane — mirrors `deckCompatibility.integration.test.ts`. Run by
 * hand with `cd client && pnpm exec vitest run --config vitest.integration.config.ts
 * --coverage.enabled=false src/services/__tests__/cardSupport.integration.test.tsx`
 * once WASM is built (uses `public/card-data.json` when present, otherwise the
 * committed `integration_cards` fixture).
 */
const WASM_PATH = resolve(__dirname, "../../wasm/engine_wasm_bg.wasm");
const CARD_DATA_PATH = resolve(__dirname, "../../../public/card-data.json");
const HAS_FULL_CARD_DATA = existsSync(CARD_DATA_PATH);
const INPUTS_PRESENT = existsSync(WASM_PATH) && (HAS_FULL_CARD_DATA || integrationCardsExist());

const AGENT_CLAUSE_FRAGMENT = "Instead of drafting a card from a booster pack";
const WEIGHT_ROOM_CLAUSE =
  "When you unlock this door, manifest dread, then put three +1/+1 counters on that creature.";

const adapterStub = vi.hoisted(() => ({
  cardDbLoaded: true,
  checkDeckCompatibility: vi.fn(),
}));

vi.unmock("../../hooks/useCardSupport");

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => adapterStub,
  subscribeSharedCardDbReady: vi.fn(() => () => {}),
}));

vi.mock("../../hooks/useEngineCardData", () => ({ useEngineCardData: () => null }));

vi.mock("../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

async function touchTap(element: HTMLElement) {
  // The tooltip adds its tap listeners in an effect, which can run after the
  // badge is already in the page. It marks the badge when it has them.
  await waitFor(() => expect(element).toHaveAttribute(OWNS_TAP_ATTRIBUTE));
  fireEvent.pointerEnter(element, { pointerType: "touch" });
  fireEvent.pointerDown(element, { pointerType: "touch" });
  fireEvent.pointerUp(element, { pointerType: "touch" });
  fireEvent.pointerLeave(element, { pointerType: "touch" });
  act(() => element.focus());
  fireEvent.click(element);
}

describe.skipIf(!INPUTS_PRESENT)("cardSupport — real engine verdict", () => {
  beforeAll(async () => {
    const bytes = await readFile(WASM_PATH);
    const module = await WebAssembly.compile(bytes);
    await init({ module_or_path: module });
    const cardData = HAS_FULL_CARD_DATA
      ? await readFile(CARD_DATA_PATH)
      : new TextEncoder().encode(await readIntegrationCardsJson());
    expect(load_card_database(cardData)).toBeGreaterThan(0);
    adapterStub.checkDeckCompatibility.mockImplementation(
      async (request: unknown) => evaluate_deck_compatibility_js(request),
    );
  }, 300_000);

  beforeEach(async () => {
    const { resetCardSupportCache } = await import("../cardSupport");
    resetCardSupportCache();
    // The environment reports any focused element as keyboard-focused, which
    // would open the tooltip without the tap.
    const matches = Element.prototype.matches;
    vi.spyOn(Element.prototype, "matches").mockImplementation(function (this: Element, selector: string) {
      return selector === ":focus-visible" ? false : matches.call(this, selector);
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("reports printed gap details for Agent of Acquisitions and Weight Room // Moldering Gym while keeping supported cards clean", async () => {
    const { lookupCardSupport } = await import("../cardSupport");

    const [agent, room, gym, shock] = await Promise.all([
      lookupCardSupport("Agent of Acquisitions"),
      lookupCardSupport("Weight Room // Moldering Gym"),
      lookupCardSupport("Moldering Gym"),
      lookupCardSupport("Shock"),
    ]);

    expect(agent.status).toBe("unsupported");
    if (agent.status === "unsupported") {
      expect(agent.card.gaps).toContain("Misparse:missing_effect");
      expect(agent.card.gap_details?.[0]?.source_text).toContain(AGENT_CLAUSE_FRAGMENT);
    }

    expect(room.status).toBe("unsupported");
    if (room.status === "unsupported") {
      expect(room.card.name).toBe("Weight Room");
      expect(room.card.entry_names).toContain("Weight Room // Moldering Gym");
      expect(room.card.gaps).toContain("Misparse:wrong_object");
      expect(room.card.gap_details).toContainEqual(
        expect.objectContaining({
          handler: "Misparse:wrong_object",
          source_text: WEIGHT_ROOM_CLAUSE,
        }),
      );
    }

    expect(gym).toEqual({ status: "supported" });
    expect(shock).toEqual({ status: "supported" });

    if (HAS_FULL_CARD_DATA) {
      expect(await lookupCardSupport("Cogwork Librarian")).toEqual({ status: "supported" });
    }
  }, 300_000);

  it("renders real engine gap reasons in CardSupportBadge, CardInspector, and the phone deck drawer list", async () => {
    const { container } = render(
      <>
        <div data-testid="agent-badge">
          <CardSupportBadge cardName="Agent of Acquisitions" />
        </div>
        <div data-testid="shock-badge">
          <CardSupportBadge cardName="Shock" />
        </div>
        <CardInspector card={{ name: "Agent of Acquisitions" }} emptyLabel="" />
        <DeckTextList
          rowAction="button"
          sections={[
            {
              key: "enchantments",
              label: "Enchantments",
              rows: [
                {
                  key: "weight-room",
                  name: "Weight Room // Moldering Gym",
                  count: 1,
                  instanceIds: ["wr-1"],
                  colorClass: "bg-emerald-500",
                  preview: { name: "Weight Room // Moldering Gym" },
                  actionLabel: "Remove Weight Room // Moldering Gym",
                  onActivate: () => {},
                },
                {
                  key: "shock",
                  name: "Shock",
                  count: 1,
                  instanceIds: ["sh-1"],
                  colorClass: "bg-red-500",
                  preview: { name: "Shock" },
                  actionLabel: "Remove Shock",
                  onActivate: () => {},
                },
              ],
            },
          ]}
        />
      </>,
    );

    const agentBadge = await within(screen.getByTestId("agent-badge")).findByRole("button", {
      name: new RegExp(AGENT_CLAUSE_FRAGMENT),
    });
    expect(agentBadge).toHaveAttribute("data-card-support", "unsupported");
    await touchTap(agentBadge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE_FRAGMENT);

    const inspectorList = await screen.findByTestId("unsupported-gap-list");
    expect(inspectorList).toHaveTextContent(AGENT_CLAUSE_FRAGMENT);
    expect(inspectorList).toHaveTextContent("Misparse:missing_effect");

    const roomRow = container.querySelector<HTMLElement>(
      '[data-deck-text-row="Weight Room // Moldering Gym"]',
    )!;
    const roomBadge = await within(roomRow).findByRole("button", {
      name: /When you unlock this door, manifest dread/,
    });
    expect(roomBadge).toHaveAttribute("data-card-support", "unsupported");
    await touchTap(roomBadge);
    expect(screen.getByRole("tooltip")).toHaveTextContent(WEIGHT_ROOM_CLAUSE);

    expect(screen.getByTestId("shock-badge").querySelector("[data-card-support]")).toBeNull();
    expect(
      container.querySelector('[data-deck-text-row="Shock"] [data-card-support]'),
    ).toBeNull();
  }, 300_000);
});

import { beforeEach, describe, expect, it } from "vitest";

import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import {
  loanerAiLaunch,
  loanerDeckText,
  onlineGameFormat,
  parseLoanerDeck,
  practiceGameFormat,
  saveLoanerAsActiveDeck,
} from "../loanerLaunch";
import type { PremadeDeck } from "../siteClient";

const deck: PremadeDeck = {
  id: "heirloom-mono-red",
  name: "Heirloom Mono-Red",
  format_ids: ["heirloom"],
  difficulty: "beginner",
  archetype: "aggro",
  plan: "Burn.",
  main: [
    { name: "Lightning Bolt", count: 4 },
    { name: "Mountain", count: 56 },
  ],
  sideboard: [{ name: "Pyroblast", count: 4 }],
};

beforeEach(() => localStorage.clear());

describe("loanerLaunch", () => {
  it("turns a premade deck into parser text and parses 60 main cards", () => {
    expect(loanerDeckText(deck)).toContain("4 Lightning Bolt");
    expect(loanerDeckText(deck)).toContain("Sideboard");
    const parsed = parseLoanerDeck(deck);
    const main = parsed.main.reduce((sum, entry) => sum + entry.count, 0);
    expect(main).toBe(60);
    expect(parsed.main.some((entry) => entry.name === "Lightning Bolt")).toBe(true);
  });

  it("saves the loaner as the active deck for MultiplayerPage handoff", () => {
    const name = saveLoanerAsActiveDeck(deck);
    expect(name).toBe("Loaner — Heirloom Mono-Red");
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe(name);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toContain("Lightning Bolt");
  });

  it("maps site formats to online engine formats and keeps Heirloom practice explicit", () => {
    expect(onlineGameFormat("pauper")).toBe("Pauper");
    expect(onlineGameFormat("pre-modern")).toBe("Premodern");
    expect(onlineGameFormat("heirloom")).toBeNull();
    expect(practiceGameFormat("heirloom")).toBe("Legacy");
  });

  it("builds an AI practice launch snapshot with the loaner deck attached", () => {
    const launch = loanerAiLaunch(deck, "Legacy");
    expect(launch.formatConfigKey).toBe("Legacy");
    expect(launch.query).toContain("difficulty=Easy");
    expect(launch.query).toContain("source=playpage");
    expect(launch.launchDeck.parsedDeck?.main.length).toBeGreaterThan(0);
  });
});

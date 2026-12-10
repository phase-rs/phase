import type { LimitedSetPool, Rarity, SheetCard } from "../core/limitedPool";

const card = (name: string, n: string, rarity: Rarity, weight = 1): SheetCard => ({
  name,
  set_code: "TST",
  collector_number: n,
  rarity,
  weight,
});

/** Small hand-made edition: 6 commons, 3 uncommons, 2 rares, 1 mythic, a foil sheet, a basic. */
export function testPool(overrides: Partial<LimitedSetPool> = {}): LimitedSetPool {
  const commons = ["C1", "C2", "C3", "C4", "C5", "C6"].map((x, i) => card(x, String(i + 1), "common"));
  const uncommons = ["U1", "U2", "U3"].map((x, i) => card(x, String(10 + i), "uncommon"));
  const rares = [card("R1", "20", "rare", 2), card("R2", "21", "rare", 2), card("M1", "22", "mythic", 1)];
  const foil = [...commons, ...uncommons, ...rares];
  const sum = (cards: SheetCard[]) => cards.reduce((t, c) => t + c.weight, 0);
  return {
    code: "TST",
    name: "Test Set",
    pack_variants: [
      {
        weight: 1,
        contents: [
          { slot: "common", count: 4, choices: [{ sheet: "common", weight: 1 }] },
          { slot: "uncommon", count: 2, choices: [{ sheet: "uncommon", weight: 1 }] },
          { slot: "rare", count: 1, choices: [{ sheet: "rare", weight: 1 }] },
          {
            slot: "wildcard",
            count: 1,
            choices: [
              { sheet: "common", weight: 3 },
              { sheet: "foil", weight: 1 },
            ],
          },
        ],
      },
    ],
    pack_variants_total_weight: 1,
    sheets: {
      common: { cards: commons, total_weight: sum(commons), foil: false },
      uncommon: { cards: uncommons, total_weight: sum(uncommons), foil: false },
      rare: { cards: rares, total_weight: sum(rares), foil: false },
      foil: { cards: foil, total_weight: sum(foil), foil: true },
      ghost: { cards: [], total_weight: 0, foil: false },
    },
    prints: [
      ...[...commons, ...uncommons, ...rares].map((c) => ({
        name: c.name,
        set_code: c.set_code,
        collector_number: c.collector_number,
        rarity: c.rarity,
        booster_eligible: true,
      })),
      { name: "Plains", set_code: "TST", collector_number: "30", rarity: "common", booster_eligible: false },
      { name: "R1", set_code: "TST", collector_number: "20", rarity: "rare", booster_eligible: true },
    ],
    basic_lands: ["Plains"],
    ...overrides,
  };
}

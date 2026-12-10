import { cardKey } from "./cardKey";
import { eligibleCards } from "./eligibility";
import type { LimitedSetPool, Rarity } from "./limitedPool";

const RARITY_ORDER: readonly Rarity[] = ["common", "uncommon", "rare", "mythic", "special", "bonus"];

export interface EditionReportRow {
  code: string;
  name: string;
  releaseDate: string | null;
  total: number;
  byRarity: Partial<Record<Rarity, number>>;
  /** Eligible cards no booster sheet of any edition can produce. */
  unobtainable: { name: string; collectorNumber: string; rarity: Rarity }[];
}

/** Every printing that some booster sheet of some edition can hand out. */
export function boosterReachableKeys(pools: Record<string, LimitedSetPool>): Set<string> {
  const reachable = new Set<string>();
  for (const pool of Object.values(pools)) {
    for (const sheet of Object.values(pool.sheets)) {
      for (const card of sheet.cards) {
        if (card.weight > 0) reachable.add(cardKey(card.set_code, card.collector_number));
      }
    }
  }
  return reachable;
}

/** One row per edition that has eligible cards, newest first. */
export function buildEligibilityReport(pools: Record<string, LimitedSetPool>): EditionReportRow[] {
  const reachable = boosterReachableKeys(pools);
  const rows: EditionReportRow[] = [];
  for (const pool of Object.values(pools)) {
    const eligible = eligibleCards(pool);
    if (eligible.length === 0) continue;
    const byRarity: Partial<Record<Rarity, number>> = {};
    for (const card of eligible) byRarity[card.rarity] = (byRarity[card.rarity] ?? 0) + 1;
    rows.push({
      code: pool.code,
      name: pool.name,
      releaseDate: pool.release_date ?? null,
      total: eligible.length,
      byRarity,
      unobtainable: eligible
        .filter((card) => !reachable.has(card.key))
        .map((card) => ({ name: card.name, collectorNumber: card.collectorNumber, rarity: card.rarity })),
    });
  }
  return rows.sort(
    (a, b) => (b.releaseDate ?? "").localeCompare(a.releaseDate ?? "") || a.name.localeCompare(b.name),
  );
}

/** Markdown for `docs/campanha-elegiveis.md`. */
export function renderEligibilityReport(rows: readonly EditionReportRow[], generatedAt: string): string {
  const cell = (row: EditionReportRow, rarity: Rarity) => String(row.byRarity[rarity] ?? 0);
  const lines = [
    "# Campanha: cartas elegíveis por edição",
    "",
    `Gerado em ${generatedAt} a partir de \`draft-pools.json\` (MTGJSON). Regenere com \`CAMPANHA_RELATORIO=1 pnpm exec vitest run src/campaign/__tests__/eligibilityReport.test.ts --coverage.enabled=false\` dentro de \`client/\`.`,
    "",
    "Critério atual: sem terrenos básicos, uma vez por (edição, número de colecionador). O filtro de molduras alternativas e o de \"o motor sabe jogar\" ainda não entram (precisam de `scryfall-printings.json` e `card-data.json`).",
    "\"Sem booster\" = nenhuma folha de nenhuma edição sorteia a carta; só Wildcard, loja ou kit poderiam entregá-la.",
    "**Limite dos dados:** `draft-pools.json` só lista cartas que saem em booster. Cartas de uma edição que nunca saem em pacote (promos, decks pré-montados, cartas de Commander) nem aparecem aqui, então a coluna \"Sem booster\" tende a 0 e **não** prova que a edição é completável. Completar uma edição, hoje, significa ter todas as cartas de booster dela.",
    "",
    `Edições: ${rows.length}. Cartas elegíveis no total: ${rows.reduce((t, r) => t + r.total, 0)}.`,
    "",
    `| Edição | Nome | Total | ${RARITY_ORDER.map((r) => r.slice(0, 3)).join(" | ")} | Sem booster |`,
    `|---|---|---:|${RARITY_ORDER.map(() => "---:").join("|")}|---:|`,
    ...rows.map(
      (r) =>
        `| ${r.code} | ${r.name} | ${r.total} | ${RARITY_ORDER.map((x) => cell(r, x)).join(" | ")} | ${r.unobtainable.length} |`,
    ),
    "",
    "## Edições com cartas impossíveis de tirar em booster",
    "",
  ];
  const impossible = rows.filter((r) => r.unobtainable.length > 0);
  if (impossible.length === 0) lines.push("Nenhuma.");
  for (const r of impossible) {
    const shown = r.unobtainable.slice(0, 15).map((c) => `${c.name} (#${c.collectorNumber})`);
    const more = r.unobtainable.length > 15 ? `, … (+${r.unobtainable.length - 15})` : "";
    lines.push(`- **${r.code}** ${r.name}: ${r.unobtainable.length} de ${r.total}. ${shown.join(", ")}${more}`);
  }
  return `${lines.join("\n")}\n`;
}

/**
 * R8.3 — Draft pick score for new players.
 *
 * Pure and deterministic: a lightweight heuristic that answers "what should I
 * pick next?" without any LLM or network call. It only advises; the pick stays
 * the player's action. UI must never call this in ranked drafts.
 */

export interface DraftScoreCard {
  instance_id?: string;
  name: string;
  rarity: string;
  colors?: readonly string[] | null;
  cmc?: number | null;
  type_line?: string | null;
}

export type DraftPickGrade = "A" | "B" | "C" | "D" | "avoid";

export interface DraftPickScore {
  instanceId: string;
  name: string;
  score: number;
  grade: DraftPickGrade;
  reason: string;
}

const RARITY_BASE: Record<string, number> = {
  mythic: 6.2,
  rare: 5.8,
  special: 5.0,
  uncommon: 5.0,
  common: 4.8,
  basic: 3.5,
};

const COLOR_ORDER = ["W", "U", "B", "R", "G"];

function cardColors(card: DraftScoreCard): string[] {
  const colors = card.colors ?? [];
  const normalized = colors
    .flatMap((entry) => String(entry).toUpperCase().split(""))
    .filter((entry) => COLOR_ORDER.includes(entry));
  return [...new Set(normalized)];
}

function poolColors(picked: readonly DraftScoreCard[]): Map<string, number> {
  const weights = new Map<string, number>();
  for (const card of picked) {
    const colors = cardColors(card);
    const weight = colors.length === 1 ? 1 : colors.length > 1 ? 0.5 : 0;
    for (const color of colors) {
      weights.set(color, (weights.get(color) ?? 0) + weight);
    }
  }
  return weights;
}

function gradeFor(score: number): DraftPickGrade {
  if (score >= 8) return "A";
  if (score >= 6.5) return "B";
  if (score >= 5) return "C";
  if (score >= 3.8) return "D";
  return "avoid";
}

/**
 * Score one card against the cards already picked. Returns a finite score in
 * [0, 10] plus a short, human-readable reason.
 */
export function scoreDraftPick(card: DraftScoreCard, picked: readonly DraftScoreCard[] = []): DraftPickScore {
  const picksMade = picked.length;
  const rarity = (card.rarity || "common").toLowerCase();
  const base = RARITY_BASE[rarity] ?? 4.4;
  let score = base;
  const reasons: Array<{ weight: number; text: string }> = [];

  if (rarity === "mythic" || rarity === "rare") {
    reasons.push({ weight: 1.2, text: `${rarity === "mythic" ? "Mythic" : "Rare"} power` });
  }

  const colors = cardColors(card);
  const pool = poolColors(picked);
  const poolTotal = [...pool.values()].reduce((sum, value) => sum + value, 0);
  if (poolTotal > 0 && colors.length > 0) {
    const inColor = colors.filter((color) => (pool.get(color) ?? 0) > 0);
    const offColor = colors.length - inColor.length;
    if (offColor === 0) {
      score += 1.4;
      reasons.push({ weight: 1.4, text: "On-color" });
    } else if (inColor.length > 0) {
      score += 0.4;
      reasons.push({ weight: 0.4, text: "Splashable color" });
    } else {
      // Off-color cards get much worse as the pool commits; keep early picks loose.
      const penalty = picksMade < 3 ? 0.5 : picksMade < 6 ? 1.5 : 2.5;
      score -= penalty;
      reasons.push({ weight: penalty, text: penalty >= 1.5 ? "Off-color" : "Off-color (early, still open)" });
    }
  } else if (poolTotal > 0 && colors.length === 0) {
    score += 0.2; // Artifacts/lands fit any deck.
  }

  const cmc = typeof card.cmc === "number" && Number.isFinite(card.cmc) ? Math.max(0, card.cmc) : 3;
  const typeLine = (card.type_line ?? "").toLowerCase();
  if (typeLine.includes("basic land")) {
    score -= 0.8;
    reasons.push({ weight: 0.8, text: "Basic land — low pick value" });
  } else if (typeLine.includes("land")) {
    score -= 0.3;
  } else if (typeLine.includes("creature") && cmc <= 2) {
    score += 0.8;
    reasons.push({ weight: 0.8, text: `Cheap ${cmc}-drop creature — early board presence` });
  } else if (typeLine.includes("creature") && cmc <= 3) {
    score += 0.3;
  }
  if ((typeLine.includes("instant") || typeLine.includes("sorcery")) && cmc <= 3) {
    score += 1.2;
    reasons.push({ weight: 1.2, text: "Cheap interaction — removal or trick" });
  }
  if (typeLine.includes("planeswalker") && cmc <= 5) {
    score += 0.4;
  }

  const sameCmc = picked.filter((entry) => entry.cmc === card.cmc && (entry.type_line ?? "").toLowerCase().includes("creature")).length;
  if (typeLine.includes("creature") && (cmc === 2 || cmc === 3) && sameCmc < 2) {
    score += 0.6;
    reasons.push({ weight: 0.6, text: `Fills a ${cmc}-drop creature gap` });
  }
  if (cmc >= 5) {
    const topEnd = picked.filter((entry) => (entry.cmc ?? 0) >= 5).length;
    if (topEnd >= 3) {
      score -= 0.5;
      reasons.push({ weight: 0.5, text: "Too many expensive cards already" });
    }
  }

  const rounded = Math.round(Math.min(10, Math.max(0, score)) * 100) / 100;
  const topReasons = [...reasons]
    .sort((a, b) => b.weight - a.weight)
    .map((entry) => entry.text)
    .filter((text, index, all) => all.indexOf(text) === index)
    .slice(0, 2);
  const reason = topReasons.length > 0 ? topReasons.join(" · ") : `${rarity} card`;
  return {
    instanceId: card.instance_id ?? card.name,
    name: card.name,
    score: rounded,
    grade: gradeFor(rounded),
    reason,
  };
}

/** Rank every card in the pack, best first. Ties keep input order. */
export function rankDraftPicks(pack: readonly DraftScoreCard[], picked: readonly DraftScoreCard[] = []): DraftPickScore[] {
  return pack
    .map((card, index) => ({ ...scoreDraftPick(card, picked), index }))
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .map(({ index: _index, ...rest }) => rest);
}

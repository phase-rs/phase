import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import type { Keyword } from "../../../adapter/types";
import { KEYWORD_ICONS, keywordIcon, keywordQualifier, keywordQualityKey } from "../keywordIcons";
import { KEYWORD_QUALITY_ART, type KeywordQuality } from "../keywordQualityArt";

const rust = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../../../../crates/phase-ast/src/types/keywords.rs"), "utf8");
const body = rust.split("pub enum Keyword {")[1].split("\n}")[0];
const variants = [...body.matchAll(/^ {4}([A-Z][A-Za-z0-9_]*)(?:,|\(| \{)/gm)].map((match) => match[1]);
describe("keyword icon wire coverage", () => {
  it("has an explicit icon for every engine Keyword variant, including payload variants", () => {
    // Deliberately reads the authority, not a duplicated snapshot of its names.
    expect(Object.keys(KEYWORD_ICONS).sort()).toEqual(variants.sort());
    for (const variant of variants) {
      if (variant !== "Unknown") expect(keywordIcon(variant), variant).not.toBe(KEYWORD_ICONS.Unknown);
    }
  });

  it("gives each wire variant its own silhouette on the wire", () => {
    const seen = new Map<string, string>();
    for (const [variant, spec] of Object.entries(KEYWORD_ICONS)) {
      expect(seen.get(spec.path), `${variant} shares an icon with ${seen.get(spec.path)}`).toBeUndefined();
      seen.set(spec.path, variant);
      expect(spec.path, variant).toMatch(/^[Mm]/);
    }
  });

  it("distinguishes landwalk and protection qualities without relying on color", () => {
    const lands = ["Plains", "Island", "Swamp", "Mountain", "Forest", "Snow"];
    expect(new Set(lands.map((land) => keywordQualifier({ Landwalk: land }).path)).size).toBe(lands.length);
    const colors = ["White", "Blue", "Black", "Red", "Green"];
    expect(new Set(colors.map((color) => keywordQualityKey({ Protection: { Color: color } }))).size).toBe(colors.length);
    expect(keywordQualityKey({ HexproofFrom: { type: "Color", data: "Red" } })).toBe(keywordQualityKey({ Protection: { Color: "Red" } }));
    expect(keywordQualityKey({ Protection: "Everything" })).not.toBe(keywordQualityKey({ Protection: "ChosenPlayer" }));
  });

  it("keeps the family base but marks numeric and cost parameters", () => {
    expect(keywordIcon({ Crew: { power: 2 } })).toBe(keywordIcon({ Crew: { power: 3 } }));
    expect(keywordQualifier({ Crew: { power: 2 } }).text).toBe("2");
    expect(keywordQualifier({ Crew: { power: 3 } }).text).toBe("3");
    expect(keywordQualifier({ Devour: { n: 1, quality: "Artifact" } }).text).toBe("1");
    const ward = (color: string) => ({ Ward: { type: "Mana", data: { type: "Cost", generic: 0, shards: [color] } } });
    expect(keywordQualifier(ward("Red"))).not.toEqual(keywordQualifier(ward("Green")));
  });
});

interface QualityCase {
  wording: string;
  keyword: Keyword;
  key: KeywordQuality | undefined;
}

const snowFilter = {
  type: "Typed",
  type_filters: [],
  controller: null,
  properties: [{ type: "HasSupertype", value: "Snow" }],
};

const onStack = { type: "InZone", zone: "Stack" };
const spellFilter = (type_filters: string[], properties: unknown[] = [onStack]) => ({
  type: "Typed",
  type_filters,
  controller: null,
  properties,
});

const manaValueFilter = {
  type: "Typed",
  type_filters: [],
  controller: null,
  properties: [{ type: "Cmc", comparator: "LE", value: { type: "Fixed", value: 3 } }],
};

const qualityCases: QualityCase[] = [
  { wording: '{"Color":"White"}', keyword: { Protection: { Color: "White" } }, key: "White" },
  { wording: '{"Color":"Blue"}', keyword: { Protection: { Color: "Blue" } }, key: "Blue" },
  { wording: '{"Color":"Black"}', keyword: { Protection: { Color: "Black" } }, key: "Black" },
  { wording: '{"Color":"Red"}', keyword: { Protection: { Color: "Red" } }, key: "Red" },
  { wording: '{"Color":"Green"}', keyword: { Protection: { Color: "Green" } }, key: "Green" },
  { wording: 'HexproofFrom {"type":"Color","data":"Red"}', keyword: { HexproofFrom: { type: "Color", data: "Red" } }, key: "Red" },
  { wording: '"Multicolored"', keyword: { Protection: "Multicolored" }, key: "Multicolored" },
  { wording: '"Everything"', keyword: { Protection: "Everything" }, key: "Everything" },
  { wording: '"ChosenColor"', keyword: { Protection: "ChosenColor" }, key: "ChosenColor" },
  { wording: '"ChosenCardType"', keyword: { Protection: "ChosenCardType" }, key: "ChosenCardType" },
  { wording: '"ChosenPlayer"', keyword: { Protection: "ChosenPlayer" }, key: "ChosenPlayer" },
  { wording: '{"FromPlayer":"TargetPlayer"}', keyword: { Protection: { FromPlayer: "TargetPlayer" } }, key: "FromPlayer" },
  { wording: '{"EachColor":"AmongPermanentsYouControl"}', keyword: { Protection: { EachColor: "AmongPermanentsYouControl" } }, key: "EachColor" },
  { wording: 'HexproofFrom {"type":"ChosenColor"}', keyword: { HexproofFrom: { type: "ChosenColor" } }, key: "ChosenColor" },
  { wording: '{"Quality":"colorless"}', keyword: { Protection: { Quality: "colorless" } }, key: "Colorless" },
  { wording: 'HexproofFrom {"type":"Quality","data":"multicolored"}', keyword: { HexproofFrom: { type: "Quality", data: "multicolored" } }, key: "Multicolored" },
  { wording: '{"CardType":"artifacts"}', keyword: { Protection: { CardType: "artifacts" } }, key: "Artifact" },
  { wording: '{"CardType":"artifact"}', keyword: { Protection: { CardType: "artifact" } }, key: "Artifact" },
  { wording: '{"CardType":"creatures"}', keyword: { Protection: { CardType: "creatures" } }, key: "Creature" },
  { wording: '{"CardType":"creature"}', keyword: { Protection: { CardType: "creature" } }, key: "Creature" },
  { wording: '{"CardType":"enchantments"}', keyword: { Protection: { CardType: "enchantments" } }, key: "Enchantment" },
  { wording: '{"CardType":"enchantment"}', keyword: { Protection: { CardType: "enchantment" } }, key: "Enchantment" },
  { wording: '{"CardType":"instants"}', keyword: { Protection: { CardType: "instants" } }, key: "Instant" },
  { wording: '{"CardType":"instant"}', keyword: { Protection: { CardType: "instant" } }, key: "Instant" },
  { wording: '{"CardType":"instant spells"}', keyword: { Protection: { CardType: "instant spells" } }, key: "Instant" },
  { wording: '{"CardType":"instant spell"}', keyword: { Protection: { CardType: "instant spell" } }, key: "Instant" },
  { wording: '{"CardType":"sorceries"}', keyword: { Protection: { CardType: "sorceries" } }, key: "Sorcery" },
  { wording: '{"CardType":"sorcery"}', keyword: { Protection: { CardType: "sorcery" } }, key: "Sorcery" },
  { wording: '{"CardType":"sorcery spells"}', keyword: { Protection: { CardType: "sorcery spells" } }, key: "Sorcery" },
  { wording: '{"CardType":"sorcery spell"}', keyword: { Protection: { CardType: "sorcery spell" } }, key: "Sorcery" },
  { wording: '{"CardType":"planeswalkers"}', keyword: { Protection: { CardType: "planeswalkers" } }, key: "Planeswalker" },
  { wording: '{"CardType":"planeswalker"}', keyword: { Protection: { CardType: "planeswalker" } }, key: "Planeswalker" },
  { wording: '{"CardType":"lands"}', keyword: { Protection: { CardType: "lands" } }, key: "Land" },
  { wording: '{"CardType":"land"}', keyword: { Protection: { CardType: "land" } }, key: "Land" },
  { wording: 'HexproofFrom {"type":"CardType","data":"artifacts"}', keyword: { HexproofFrom: { type: "CardType", data: "artifacts" } }, key: "Artifact" },
  { wording: 'HexproofFrom {"type":"CardType","data":"creatures"}', keyword: { HexproofFrom: { type: "CardType", data: "creatures" } }, key: "Creature" },
  { wording: 'HexproofFrom {"type":"CardType","data":"enchantments"}', keyword: { HexproofFrom: { type: "CardType", data: "enchantments" } }, key: "Enchantment" },
  { wording: 'HexproofFrom {"type":"CardType","data":"instants"}', keyword: { HexproofFrom: { type: "CardType", data: "instants" } }, key: "Instant" },
  { wording: '{"CardType":"artifacts and enchantments"}', keyword: { Protection: { CardType: "artifacts and enchantments" } }, key: "Several" },
  { wording: '{"CardType":"artifacts, enchantments"}', keyword: { Protection: { CardType: "artifacts, enchantments" } }, key: "Several" },
  { wording: 'HexproofFrom {"type":"CardType","data":"artifacts and enchantments"}', keyword: { HexproofFrom: { type: "CardType", data: "artifacts and enchantments" } }, key: "Several" },
  { wording: 'HexproofFrom {"type":"CardType","data":"activated and triggered abilities"}', keyword: { HexproofFrom: { type: "CardType", data: "activated and triggered abilities" } }, key: undefined },
  { wording: '{"CardType":"vampires"}', keyword: { Protection: { CardType: "vampires" } }, key: undefined },
  { wording: 'HexproofFrom {"type":"CardType","data":"humans"}', keyword: { HexproofFrom: { type: "CardType", data: "humans" } }, key: undefined },
  { wording: '{"Filter":{"properties":[{"type":"HasSupertype","value":"Snow"}]}}', keyword: { Protection: { Filter: snowFilter } }, key: "Snow" },
  { wording: '{"Filter":{"properties":[{"type":"HasSupertype","value":"Snow"}],"type_filters":["Artifact"]}}', keyword: { Protection: { Filter: { ...snowFilter, type_filters: ["Artifact"] } } }, key: undefined },
  { wording: '{"Filter":{"properties":[{"type":"Cmc"}]}}', keyword: { Protection: { Filter: manaValueFilter } }, key: undefined },
  { wording: '{"Filter":"instant spells"}', keyword: { Protection: { Filter: spellFilter(["Instant"]) } }, key: "Instant" },
  { wording: '{"Filter":"sorcery spells"}', keyword: { Protection: { Filter: spellFilter(["Sorcery"]) } }, key: "Sorcery" },
  { wording: '{"Filter":"colored spells"}', keyword: { Protection: { Filter: spellFilter([], [onStack, { type: "ColorCount", comparator: "GE", count: 1 }]) } }, key: undefined },
  { wording: '{"Quality":"monocolored"}', keyword: { Protection: { Quality: "monocolored" } }, key: undefined },
  { wording: 'HexproofFrom {"type":"Quality","data":"monocolored"}', keyword: { HexproofFrom: { type: "Quality", data: "monocolored" } }, key: undefined },
  { wording: '{"CardType":"legendary creatures"}', keyword: { Protection: { CardType: "legendary creatures" } }, key: undefined },
  { wording: '{"Quality":"the color of its controller\'s choice"}', keyword: { Protection: { Quality: "the color of its controller's choice" } }, key: undefined },
  { wording: '"RingBearers"', keyword: { Protection: "RingBearers" }, key: undefined },
  { wording: '"ChosenCardName"', keyword: { Protection: "ChosenCardName" }, key: undefined },
  { wording: '{"Landwalk":"Island"}', keyword: { Landwalk: "Island" }, key: undefined },
  { wording: '"Flying"', keyword: "Flying", key: undefined },
  // Names that every plain object inherits are not table entries.
  { wording: '"constructor"', keyword: { Protection: "constructor" } as unknown as Keyword, key: undefined },
  { wording: '{"Color":"constructor"}', keyword: { Protection: { Color: "constructor" } } as unknown as Keyword, key: undefined },
  { wording: '{"Quality":"constructor"}', keyword: { Protection: { Quality: "constructor" } }, key: undefined },
  { wording: 'HexproofFrom {"type":"Color","data":"constructor"}', keyword: { HexproofFrom: { type: "Color", data: "constructor" } } as unknown as Keyword, key: undefined },
  { wording: '{"CardType":"constructor"}', keyword: { Protection: { CardType: "constructor" } }, key: undefined },
];

describe("keyword quality art", () => {
  it.each(qualityCases)("maps $wording to $key", ({ keyword, key }) => {
    expect(keywordQualityKey(keyword)).toBe(key);
  });

  it("has a distinct drawing for every reachable quality", () => {
    const keys = Object.keys(KEYWORD_QUALITY_ART) as KeywordQuality[];
    const reachable = [...new Set(qualityCases.flatMap(({ key }) => key ? [key] : []))].sort();
    expect(keys.sort()).toEqual(reachable);
    const paths = keys.map((key) => KEYWORD_QUALITY_ART[key].path);
    expect(new Set(paths).size).toBe(paths.length);
    for (const key of keys) expect(KEYWORD_QUALITY_ART[key].path, key).toMatch(/^[Mm]/);
  });
});

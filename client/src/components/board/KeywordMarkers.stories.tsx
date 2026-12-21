import type { Meta, StoryObj } from "@storybook/react-vite";
import { useTranslation } from "react-i18next";

import type { Keyword } from "../../adapter/types";
import { KeywordIcon } from "../icons/KeywordIcon";
import { KEYWORD_ICONS } from "../icons/keywordIcons";
import { KEYWORD_QUALITY_ART, type KeywordQuality } from "../icons/keywordQualityArt";
import { KeywordMarker } from "./KeywordMarker";
import { KeywordStrip } from "./KeywordStrip";

const QUALITY_SAMPLES: Record<KeywordQuality, Keyword> = {
  White: { Protection: { Color: "White" } },
  Blue: { Protection: { Color: "Blue" } },
  Black: { Protection: { Color: "Black" } },
  Red: { Protection: { Color: "Red" } },
  Green: { Protection: { Color: "Green" } },
  Multicolored: { Protection: "Multicolored" },
  Everything: { Protection: "Everything" },
  ChosenColor: { Protection: "ChosenColor" },
  ChosenCardType: { Protection: "ChosenCardType" },
  ChosenPlayer: { Protection: "ChosenPlayer" },
  FromPlayer: { Protection: { FromPlayer: "TargetPlayer" } },
  EachColor: { Protection: { EachColor: "AmongPermanentsYouControl" } },
  Colorless: { Protection: { Quality: "colorless" } },
  Artifact: { Protection: { CardType: "artifacts" } },
  Creature: { Protection: { CardType: "creatures" } },
  Enchantment: { Protection: { CardType: "enchantments" } },
  Instant: { Protection: { CardType: "instant spells" } },
  Sorcery: { Protection: { CardType: "sorcery spells" } },
  Planeswalker: { Protection: { CardType: "planeswalkers" } },
  Land: { Protection: { CardType: "lands" } },
  Snow: { Protection: { Filter: {
    type: "Typed",
    type_filters: [],
    controller: null,
    properties: [{ type: "HasSupertype", value: "Snow" }],
  } } },
  CreatureType: { Protection: { CardType: "humans" } },
  Several: { HexproofFrom: { type: "CardType", data: "artifacts and enchantments" } },
};

/** Live inventory: every engine variant, both provenance shapes, actual tiny sizes. */
function KeywordMarkersGallery() {
  const { t } = useTranslation("game");
  const families: Keyword[] = [
    ...["Plains", "Island", "Swamp", "Mountain", "Forest", "Snow", "Nonbasic", "Legendary"].map((land) => ({ Landwalk: land })),
    ...["White", "Blue", "Black", "Red", "Green"].map((color) => ({ Protection: { Color: color } })),
    { Protection: "Everything" }, { Protection: "ChosenPlayer" },
    { Ward: { type: "Mana", data: { type: "Cost", generic: 2, shards: [] } } },
    { Ward: { type: "PayLife", data: 2 } },
    { Crew: { power: 3, once_per_turn: null } },
  ];
  const serraKeywords = [
    ...(["Flying", "Vigilance"] as const).map((keyword) => ({ keyword, origin: { kind: "printed" as const } })),
    ...(["FirstStrike", "Trample", "Haste", { Protection: { Color: "Black" } }, { Protection: { Color: "Red" } }] satisfies Keyword[])
      .map((keyword) => ({ keyword, origin: { kind: "granted" as const, source_name: "Akroma's Memorial" } })),
  ];
  return (
    <div className="min-h-screen space-y-8 bg-slate-900 p-6 text-slate-100">
      <div className="flex flex-wrap items-start gap-10 pb-6">
        {[76, 104, 150].map((width) => (
          <div key={width} className="relative rounded-lg border border-slate-400 bg-gradient-to-br from-slate-600 to-slate-800" style={{ width, height: width * 0.76 }}>
            <KeywordStrip cardName="Serra Angel" keywords={serraKeywords} badgeSize="clamp(11px, 2vw, 24px)" />
          </div>
        ))}
      </div>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
        {(Object.keys(KEYWORD_QUALITY_ART) as KeywordQuality[]).map((quality) => {
          const keyword = QUALITY_SAMPLES[quality];
          return (
            <div key={quality} className="rounded border border-slate-600 p-3">
              <strong className="block break-words text-sm">{quality}</strong>
              <div className="mt-2 flex flex-wrap items-center gap-4">
                {[11, 16, 24].map((size) => (
                  <div key={size} className="flex items-center gap-2" style={{ fontSize: size }}>
                    <span style={{ width: size, height: size }}><KeywordIcon keyword={keyword} /></span>
                    <span aria-label={t("markers.printed")} style={{ width: size, height: size }}><KeywordMarker keyword={keyword} diamond={false} /></span>
                    <span aria-label={t("markers.granted")} style={{ width: size, height: size }}><KeywordMarker keyword={keyword} diamond /></span>
                  </div>
                ))}
              </div>
              <code className="mt-2 block min-w-0 break-words text-xs">{JSON.stringify(keyword)}</code>
            </div>
          );
        })}
      </div>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
        {Object.entries(KEYWORD_ICONS).map(([variant, spec]) => (
          <div key={variant} className="rounded border border-slate-600 p-3">
            <strong className="block break-words text-sm">{variant}</strong>
            <span className="block text-xs text-slate-300">{spec.concept}</span>
            <div className="mt-2 flex flex-wrap items-center gap-4">
              {[11, 16, 24].map((size) => (
                <div key={size} className="flex items-center gap-2" style={{ fontSize: size }}>
                  <span style={{ width: size, height: size }}><KeywordIcon keyword={variant} /></span>
                  <span aria-label={t("markers.printed")} style={{ width: size, height: size }}><KeywordMarker keyword={variant} diamond={false} /></span>
                  <span aria-label={t("markers.granted")} style={{ width: size, height: size }}><KeywordMarker keyword={variant} diamond /></span>
                </div>
              ))}
            </div>
          </div>
        ))}
        {families.map((keyword, index) => <div key={index} className="flex items-center gap-3 rounded border border-slate-600 p-3"><span className="h-6 w-6 text-2xl"><KeywordIcon keyword={keyword} /></span><code className="min-w-0 break-words text-xs">{JSON.stringify(keyword)}</code></div>)}
      </div>
    </div>
  );
}

const meta = {
  title: "Board/Keyword markers/Design A",
  component: KeywordMarkersGallery,
  parameters: { layout: "fullscreen" },
  tags: ["!autodocs"],
} satisfies Meta<typeof KeywordMarkersGallery>;
export default meta;
type Story = StoryObj<typeof meta>;
export const Inventory: Story = {};

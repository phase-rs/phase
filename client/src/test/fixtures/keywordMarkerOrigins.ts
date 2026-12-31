import type { Keyword, KeywordView } from "../../adapter/types";

export const wardTwo: Keyword = { Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } };

export const keywordMarkerOrigins = [
  { card: "Black Knight", row: { keyword: { Protection: { Color: "White" } }, origin: { kind: "printed" } }, label: "Protection from white", boardOnlyDetail: "Printed", shape: "circle" },
  { card: "Black Knight", row: { keyword: { Protection: { Color: "Red" } }, origin: { kind: "granted", source_name: "Mother of Runes" } }, label: "Protection from red", detail: "(from Mother of Runes)", shape: "diamond" },
  { card: "Grizzly Bears", row: { keyword: "Flying", origin: { kind: "granted" } }, label: "Flying", boardOnlyDetail: "Granted", shape: "diamond" },
  { card: "Grizzly Bears", cause: "Cloak", row: { keyword: wardTwo, origin: { kind: "cloaked" } }, label: "Ward {2}", detail: "(from being cloaked)", shape: "diamond" },
  { card: "Granite Witness", cause: "Disguise", row: { keyword: wardTwo, origin: { kind: "disguised" } }, label: "Ward {2}", detail: "(from disguise)", shape: "diamond" },
  { card: "Serra Angel", row: { keyword: "Flying", origin: { kind: "unknown" } }, label: "Flying", detail: "Unknown", shape: "diamond" },
] satisfies { card: string; row: KeywordView; cause?: "Cloak" | "Disguise"; label: string; detail?: string; boardOnlyDetail?: string; shape: string }[];

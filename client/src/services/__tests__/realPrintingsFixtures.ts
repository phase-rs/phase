// Real-card printings fixtures, shared by the vitest suites. Every value below
// is copied verbatim from the canonical client/public assets of 2026-10-04
// (scryfall-printings.json and scryfall-data.json, Scryfall bulk of that date);
// do not hand-edit them, regenerate them with the jq command above each one.
// Oracle ids are MTGJSON AtomicCards 5.3.0+20261004 `scryfallOracleId`s.
//
// This module imports nothing but types, so any suite can share it.
import type { PrintingEntry } from "../scryfall.ts";

/** Eternal Witness (shard `3`, 28 printings in the 2026-10-04 catalog). */
export const WITNESS_ORACLE = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";

/**
 * Eternal Witness catalog indices 0, 2, 3, 8, 15, 26 and 27, in catalog
 * (newest-first) order: aa2 13, sld 1522★, sld 1522, 2x2 368, puma U16,
 * wc04 jn86, 5dn 86. None is the canonical image printing of `WITNESS_DATA`.
 *
 * jq -c --arg o 30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c '.[$o] | [.[0], .[2], .[3], .[8], .[15], .[26], .[27]]' client/public/scryfall-printings.json
 */
export const WITNESS_ROWS: readonly PrintingEntry[] = [
  {
    "id": "05c1ce9a-2d66-4815-aead-91257fe1ff74",
    "set": "aa2",
    "set_name": "Arena Anthology 2",
    "collector_number": "13",
    "released_at": "2025-08-19",
    "border_color": "black",
    "frame_effects": [],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/0/5/05c1ce9a-2d66-4815-aead-91257fe1ff74.jpg?1783905591",
        "art_crop": "https://cards.scryfall.io/art_crop/front/0/5/05c1ce9a-2d66-4815-aead-91257fe1ff74.jpg?1783905591"
      }
    ]
  },
  {
    "id": "9e29f615-e2db-428b-9459-50190ee614ea",
    "set": "sld",
    "set_name": "Secret Lair Drop",
    "collector_number": "1522★",
    "released_at": "2024-02-05",
    "border_color": "borderless",
    "frame_effects": [],
    "full_art": true,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/9/e/9e29f615-e2db-428b-9459-50190ee614ea.jpg?1783913082",
        "art_crop": "https://cards.scryfall.io/art_crop/front/9/e/9e29f615-e2db-428b-9459-50190ee614ea.jpg?1783913082"
      }
    ]
  },
  {
    "id": "362b72b5-4f63-43e2-bd09-4398b6aef5f3",
    "set": "sld",
    "set_name": "Secret Lair Drop",
    "collector_number": "1522",
    "released_at": "2024-02-05",
    "border_color": "borderless",
    "frame_effects": [],
    "full_art": true,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/3/6/362b72b5-4f63-43e2-bd09-4398b6aef5f3.jpg?1783913082",
        "art_crop": "https://cards.scryfall.io/art_crop/front/3/6/362b72b5-4f63-43e2-bd09-4398b6aef5f3.jpg?1783913082"
      }
    ]
  },
  {
    "id": "cf722227-5b90-47e3-9f56-5ba43114c14e",
    "set": "2x2",
    "set_name": "Double Masters 2022",
    "collector_number": "368",
    "released_at": "2022-07-08",
    "border_color": "borderless",
    "frame_effects": [
      "inverted"
    ],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/c/f/cf722227-5b90-47e3-9f56-5ba43114c14e.jpg?1783921766",
        "art_crop": "https://cards.scryfall.io/art_crop/front/c/f/cf722227-5b90-47e3-9f56-5ba43114c14e.jpg?1783921766"
      }
    ]
  },
  {
    "id": "47961be7-f8c8-4aa0-afa1-51a20a129406",
    "set": "puma",
    "set_name": "Ultimate Box Topper",
    "collector_number": "U16",
    "released_at": "2018-12-07",
    "border_color": "black",
    "frame_effects": [
      "extendedart"
    ],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/4/7/47961be7-f8c8-4aa0-afa1-51a20a129406.jpg?1783933744",
        "art_crop": "https://cards.scryfall.io/art_crop/front/4/7/47961be7-f8c8-4aa0-afa1-51a20a129406.jpg?1783933744"
      }
    ]
  },
  {
    "id": "c523bdf0-7e61-4b28-bd94-1a21b00aa494",
    "set": "wc04",
    "set_name": "World Championship Decks 2004",
    "collector_number": "jn86",
    "released_at": "2004-09-01",
    "border_color": "gold",
    "frame_effects": [],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/c/5/c523bdf0-7e61-4b28-bd94-1a21b00aa494.jpg?1783944357",
        "art_crop": "https://cards.scryfall.io/art_crop/front/c/5/c523bdf0-7e61-4b28-bd94-1a21b00aa494.jpg?1783944357"
      }
    ]
  },
  {
    "id": "c7e10ca7-1e5d-4224-82cf-798a4d436d72",
    "set": "5dn",
    "set_name": "Fifth Dawn",
    "collector_number": "86",
    "released_at": "2004-06-04",
    "border_color": "black",
    "frame_effects": [],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/c/7/c7e10ca7-1e5d-4224-82cf-798a4d436d72.jpg?1783944390",
        "art_crop": "https://cards.scryfall.io/art_crop/front/c/7/c7e10ca7-1e5d-4224-82cf-798a4d436d72.jpg?1783944390"
      }
    ]
  }
];

/**
 * Eternal Witness's scryfall-data entry. Its canonical image is printing
 * `39704000-65d3-4d39-849e-a3b617376bbc`, which `WITNESS_ROWS` does not hold.
 *
 * jq -c '."eternal witness"' client/public/scryfall-data.json
 */
export const WITNESS_DATA = {
  "oracle_id": "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c",
  "face_names": [
    "eternal witness"
  ],
  "faces": [
    {
      "normal": "https://cards.scryfall.io/normal/front/3/9/39704000-65d3-4d39-849e-a3b617376bbc.jpg?1783915632",
      "art_crop": "https://cards.scryfall.io/art_crop/front/3/9/39704000-65d3-4d39-849e-a3b617376bbc.jpg?1783915632"
    }
  ],
  "layout": "normal",
  "name": "Eternal Witness",
  "mana_cost": "{1}{G}{G}",
  "cmc": 3.0,
  "type_line": "Creature — Human Shaman",
  "colors": [
    "G"
  ],
  "color_identity": [
    "G"
  ],
  "keywords": []
};

/** War Room (shard `7`, 14 printings in the 2026-10-04 catalog). */
export const WAR_ROOM_ORACLE = "71c52bf5-2a5d-488e-8b15-7ef290e4b77d";

/**
 * War Room soc 422 then cmm 1054, in catalog order.
 *
 * jq -c --arg o 71c52bf5-2a5d-488e-8b15-7ef290e4b77d '.[$o] | map(select(.set=="soc" or (.set=="cmm" and .collector_number=="1054")))' client/public/scryfall-printings.json
 */
export const WAR_ROOM_ROWS: readonly PrintingEntry[] = [
  {
    "id": "0775b4be-881c-4832-8954-d961064315b6",
    "set": "soc",
    "set_name": "Secrets of Strixhaven Commander",
    "collector_number": "422",
    "released_at": "2026-04-24",
    "border_color": "black",
    "frame_effects": [],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/0/7/0775b4be-881c-4832-8954-d961064315b6.jpg?1783903712",
        "art_crop": "https://cards.scryfall.io/art_crop/front/0/7/0775b4be-881c-4832-8954-d961064315b6.jpg?1783903712"
      }
    ]
  },
  {
    "id": "dd2f5f65-4ab7-43c8-8a14-422fcfac80df",
    "set": "cmm",
    "set_name": "Commander Masters",
    "collector_number": "1054",
    "released_at": "2023-08-04",
    "border_color": "black",
    "frame_effects": [],
    "full_art": false,
    "faces": [
      {
        "normal": "https://cards.scryfall.io/normal/front/d/d/dd2f5f65-4ab7-43c8-8a14-422fcfac80df.jpg?1783915369",
        "art_crop": "https://cards.scryfall.io/art_crop/front/d/d/dd2f5f65-4ab7-43c8-8a14-422fcfac80df.jpg?1783915369"
      }
    ]
  }
];

/**
 * War Room's scryfall-data entry (its canonical image is soc 422).
 *
 * jq -c '."war room"' client/public/scryfall-data.json
 */
const WAR_ROOM_DATA = {
  "oracle_id": "71c52bf5-2a5d-488e-8b15-7ef290e4b77d",
  "face_names": [
    "war room"
  ],
  "faces": [
    {
      "normal": "https://cards.scryfall.io/normal/front/0/7/0775b4be-881c-4832-8954-d961064315b6.jpg?1783903712",
      "art_crop": "https://cards.scryfall.io/art_crop/front/0/7/0775b4be-881c-4832-8954-d961064315b6.jpg?1783903712"
    }
  ],
  "layout": "normal",
  "name": "War Room",
  "mana_cost": "",
  "cmc": 0.0,
  "type_line": "Land",
  "colors": [],
  "color_identity": [],
  "keywords": []
};

/** Scryfall's preview-season placeholder image. */
const SOON = "https://errors.scryfall.com/soon.jpg";

/**
 * War Room in Scryfall's documented preview state: the scryfall-data entry's
 * faces and soc 422's faces are the placeholder image, and cmm 1054 keeps its
 * real art. The 2026-10-04 assets hold no placeholder, so this is the one
 * derived value here. Each call returns fresh objects.
 */
export function placeholderWarRoom(): { entry: typeof WAR_ROOM_DATA; rows: PrintingEntry[] } {
  const placeholderFaces = () => [{ normal: SOON, art_crop: SOON }];
  const [soc, cmm] = WAR_ROOM_ROWS;
  return {
    entry: { ...WAR_ROOM_DATA, faces: placeholderFaces() },
    rows: [{ ...soc, faces: placeholderFaces() }, { ...cmm }],
  };
}

/** Seedship Agrarian (shard `0`): a single printing, so the catalog holds no list for it. */
export const SEEDSHIP_ORACLE = "003d9c17-5d5c-469f-ad87-d78faf55e025";

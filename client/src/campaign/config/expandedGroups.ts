/**
 * Groups of editions for Limited Expanded (reference spec, section 8): editions of the same block
 * or world, whose cards a deck may mix. An edition that is in no group counts as a group of its own
 * (see `core/editionGroups.ts`). Codes are upper case, as in the campaign's card keys.
 *
 * The first five groups are the spec's own examples; the rest follow the same rule (the sets of one
 * block, in release order). This is data: add or fix a group here and nothing else changes.
 */
export const EXPANDED_GROUPS: readonly (readonly string[])[] = [
  ["MRD", "DST", "5DN"], // Mirrodin
  ["LRW", "MOR", "SHM", "EVE", "ECL"], // Lorwyn
  ["ZEN", "WWK", "ROE"], // Zendikar
  ["CSP", "TSP", "PLC", "FUT", "TSR"], // Time Spiral
  ["M10", "M11", "M12"], // Core 2010–2012
  ["MIR", "VIS", "WTH"], // Mirage
  ["TMP", "STH", "EXO"], // Tempest
  ["USG", "ULG", "UDS"], // Urza
  ["MMQ", "NEM", "PCY"], // Masques
  ["INV", "PLS", "APC"], // Invasion
  ["ODY", "TOR", "JUD"], // Odyssey
  ["ONS", "LGN", "SCG"], // Onslaught
  ["CHK", "BOK", "SOK"], // Kamigawa
  ["RAV", "GPT", "DIS"], // Ravnica
  ["ALA", "CON", "ARB"], // Alara
  ["SOM", "MBS", "NPH"], // Scars of Mirrodin
  ["ISD", "DKA", "AVR"], // Innistrad
  ["RTR", "GTC", "DGM"], // Return to Ravnica
  ["THS", "BNG", "JOU"], // Theros
  ["KTK", "FRF", "DTK"], // Khans of Tarkir
  ["BFZ", "OGW"], // Battle for Zendikar
  ["SOI", "EMN"], // Shadows over Innistrad
  ["KLD", "AER"], // Kaladesh
  ["AKH", "HOU"], // Amonkhet
  ["XLN", "RIX"], // Ixalan
];

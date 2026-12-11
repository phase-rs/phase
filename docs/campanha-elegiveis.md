# Campanha: cartas elegíveis por edição

Gerado em 2026-12-10 a partir de `draft-pools.json` (MTGJSON). Regenere com `CAMPANHA_RELATORIO=1 pnpm exec vitest run src/campaign/__tests__/eligibilityReport.test.ts --coverage.enabled=false` dentro de `client/`.

Critério atual: sem terrenos básicos, uma vez por (edição, número de colecionador). O filtro de molduras alternativas e o de "o motor sabe jogar" ainda não entram (precisam de `scryfall-printings.json` e `card-data.json`).
"Sem booster" = nenhuma folha de nenhuma edição sorteia a carta; só Wildcard, loja ou kit poderiam entregá-la.
**Limite dos dados:** `draft-pools.json` só lista cartas que saem em booster. Cartas de uma edição que nunca saem em pacote (promos, decks pré-montados, cartas de Commander) nem aparecem aqui, então a coluna "Sem booster" tende a 0 e **não** prova que a edição é completável. Completar uma edição, hoje, significa ter todas as cartas de booster dela.

Edições: 177. Cartas elegíveis no total: 46843.

| Edição | Nome | Total | com | unc | rar | myt | spe | bon | Sem booster |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| TRK | Star Trek | 410 | 92 | 138 | 133 | 47 | 0 | 0 | 0 |
| MBC | Mystery Booster Commander Edition | 80 | 1 | 16 | 63 | 0 | 0 | 0 | 0 |
| FRA | Reality Fracture | 376 | 81 | 124 | 121 | 50 | 0 | 0 | 0 |
| HOB | The Hobbit | 238 | 67 | 65 | 77 | 29 | 0 | 0 | 0 |
| MSH | Marvel Super Heroes | 364 | 94 | 112 | 99 | 59 | 0 | 0 | 0 |
| SOS | Secrets of Strixhaven | 290 | 86 | 100 | 71 | 33 | 0 | 0 | 0 |
| TMT | Teenage Mutant Ninja Turtles | 247 | 69 | 68 | 83 | 27 | 0 | 0 | 0 |
| ECL | Lorwyn Eclipsed | 336 | 81 | 110 | 101 | 44 | 0 | 0 | 0 |
| TLA | Avatar: The Last Airbender | 343 | 91 | 114 | 96 | 42 | 0 | 0 | 0 |
| SPM | Marvel's Spider-Man | 221 | 65 | 58 | 74 | 24 | 0 | 0 | 0 |
| EOE | Edge of Eternities | 301 | 81 | 100 | 88 | 32 | 0 | 0 | 0 |
| FIN | Final Fantasy | 405 | 93 | 139 | 131 | 42 | 0 | 0 | 0 |
| TDM | Tarkir: Dragonstorm | 378 | 97 | 115 | 121 | 45 | 0 | 0 | 0 |
| DFT | Aetherdrift | 355 | 100 | 117 | 105 | 33 | 0 | 0 | 0 |
| INR | Innistrad Remastered | 470 | 127 | 184 | 113 | 46 | 0 | 0 | 0 |
| FDN | Foundations | 341 | 92 | 109 | 103 | 37 | 0 | 0 | 0 |
| DSK | Duskmourn: House of Horror | 352 | 93 | 108 | 113 | 38 | 0 | 0 | 0 |
| BLB | Bloomburrow | 322 | 81 | 100 | 100 | 41 | 0 | 0 | 0 |
| MB2 | Mystery Booster 2 | 377 | 52 | 74 | 222 | 29 | 0 | 0 | 0 |
| ACR | Assassin's Creed | 144 | 0 | 63 | 53 | 28 | 0 | 0 | 0 |
| MH3 | Modern Horizons 3 | 428 | 87 | 135 | 152 | 54 | 0 | 0 | 0 |
| OTJ | Outlaws of Thunder Junction | 291 | 91 | 100 | 70 | 30 | 0 | 0 | 0 |
| CLU | Ravnica: Clue Edition | 232 | 127 | 65 | 29 | 11 | 0 | 0 | 0 |
| MKM | Murders at Karlov Manor | 362 | 93 | 120 | 110 | 39 | 0 | 0 | 0 |
| RVR | Ravnica Remastered | 435 | 134 | 116 | 139 | 46 | 0 | 0 | 0 |
| LCI | The Lost Caverns of Ixalan | 347 | 108 | 106 | 90 | 43 | 0 | 0 | 0 |
| WOE | Wilds of Eldraine | 292 | 101 | 80 | 78 | 33 | 0 | 0 | 0 |
| CMM | Commander Masters | 518 | 142 | 153 | 169 | 53 | 1 | 0 | 0 |
| LTR | The Lord of the Rings: Tales of Middle-earth | 348 | 109 | 107 | 97 | 35 | 0 | 0 | 0 |
| MAT | March of the Machine: The Aftermath | 100 | 0 | 30 | 50 | 20 | 0 | 0 | 0 |
| MOM | March of the Machine | 307 | 116 | 80 | 78 | 33 | 0 | 0 | 0 |
| ONE | Phyrexia: All Will Be One | 329 | 107 | 87 | 91 | 44 | 0 | 0 | 0 |
| DMR | Dominaria Remastered | 446 | 126 | 120 | 143 | 57 | 0 | 0 | 0 |
| BRO | The Brothers' War | 275 | 101 | 80 | 69 | 25 | 0 | 0 | 0 |
| UNF | Unfinity | 376 | 132 | 128 | 90 | 26 | 0 | 0 | 0 |
| DMU | Dominaria United | 316 | 101 | 100 | 80 | 35 | 0 | 0 | 0 |
| 2X2 | Double Masters 2022 | 412 | 101 | 101 | 150 | 60 | 0 | 0 | 0 |
| CLB | Commander Legends: Battle for Baldur's Gate | 450 | 151 | 154 | 102 | 42 | 1 | 0 | 0 |
| SNC | Streets of New Capenna | 340 | 111 | 95 | 96 | 38 | 0 | 0 | 0 |
| NEO | Kamigawa: Neon Dynasty | 396 | 134 | 103 | 118 | 41 | 0 | 0 | 0 |
| DBL | Innistrad: Double Feature | 534 | 200 | 166 | 128 | 40 | 0 | 0 | 0 |
| VOW | Innistrad: Crimson Vow | 318 | 107 | 93 | 89 | 29 | 0 | 0 | 0 |
| MID | Innistrad: Midnight Hunt | 315 | 107 | 93 | 88 | 27 | 0 | 0 | 0 |
| AFR | Adventures in the Forgotten Realms | 338 | 118 | 104 | 83 | 33 | 0 | 0 | 0 |
| MH2 | Modern Horizons 2 | 441 | 124 | 125 | 134 | 58 | 0 | 0 | 0 |
| STX | Strixhaven: School of Mages | 284 | 105 | 80 | 69 | 30 | 0 | 0 | 0 |
| TSR | Time Spiral Remastered | 409 | 121 | 100 | 53 | 15 | 120 | 0 | 0 |
| KHM | Kaldheim | 323 | 111 | 92 | 82 | 38 | 0 | 0 | 0 |
| CMR | Commander Legends | 464 | 141 | 160 | 102 | 59 | 2 | 0 | 0 |
| ZNR | Zendikar Rising | 298 | 110 | 86 | 77 | 25 | 0 | 0 | 0 |
| 2XM | Double Masters | 332 | 91 | 80 | 121 | 40 | 0 | 0 | 0 |
| M21 | Core Set 2021 | 298 | 116 | 85 | 62 | 35 | 0 | 0 | 0 |
| IKO | Ikoria: Lair of Behemoths | 297 | 116 | 95 | 63 | 23 | 0 | 0 | 0 |
| THB | Theros Beyond Death | 263 | 101 | 85 | 53 | 24 | 0 | 0 | 0 |
| ELD | Throne of Eldraine | 282 | 115 | 89 | 58 | 20 | 0 | 0 | 0 |
| M20 | Core Set 2020 | 260 | 112 | 80 | 53 | 15 | 0 | 0 | 0 |
| MH1 | Modern Horizons | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| WAR | War of the Spark | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| RNA | Ravnica Allegiance | 259 | 111 | 80 | 53 | 15 | 0 | 0 | 0 |
| UMA | Ultimate Masters | 254 | 101 | 80 | 53 | 20 | 0 | 0 | 0 |
| GRN | Guilds of Ravnica | 259 | 111 | 80 | 53 | 15 | 0 | 0 | 0 |
| M19 | Core Set 2019 | 260 | 111 | 80 | 53 | 16 | 0 | 0 | 0 |
| BBD | Battlebond | 251 | 101 | 80 | 53 | 17 | 0 | 0 | 0 |
| DOM | Dominaria | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| A25 | Masters 25 | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| RIX | Rivals of Ixalan | 191 | 70 | 60 | 48 | 13 | 0 | 0 | 0 |
| UST | Unstable | 263 | 97 | 90 | 61 | 15 | 0 | 0 | 0 |
| IMA | Iconic Masters | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| XLN | Ixalan | 259 | 101 | 80 | 63 | 15 | 0 | 0 | 0 |
| HOU | Hour of Devastation | 184 | 70 | 60 | 42 | 12 | 0 | 0 | 0 |
| AKH | Amonkhet | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| MM3 | Modern Masters 2017 | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| AER | Aether Revolt | 184 | 70 | 60 | 42 | 12 | 0 | 0 | 0 |
| KLD | Kaladesh | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| CN2 | Conspiracy: Take the Crown | 222 | 90 | 67 | 50 | 15 | 0 | 0 | 0 |
| EMN | Eldritch Moon | 205 | 74 | 70 | 47 | 14 | 0 | 0 | 0 |
| EMA | Eternal Masters | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| SOI | Shadows over Innistrad | 282 | 105 | 100 | 59 | 18 | 0 | 0 | 0 |
| OGW | Oath of the Gatewatch | 182 | 68 | 60 | 42 | 12 | 0 | 0 | 0 |
| BFZ | Battle for Zendikar | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| ORI | Magic Origins | 252 | 101 | 80 | 55 | 16 | 0 | 0 | 0 |
| MM2 | Modern Masters 2015 | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| DTK | Dragons of Tarkir | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| FRF | Fate Reforged | 181 | 70 | 60 | 41 | 10 | 0 | 0 | 0 |
| KTK | Khans of Tarkir | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| M15 | Magic 2015 | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| CNS | Conspiracy | 210 | 89 | 68 | 43 | 10 | 0 | 0 | 0 |
| JOU | Journey into Nyx | 165 | 60 | 60 | 35 | 10 | 0 | 0 | 0 |
| BNG | Born of the Gods | 165 | 60 | 60 | 35 | 10 | 0 | 0 | 0 |
| THS | Theros | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| M14 | Magic 2014 | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| MMA | Modern Masters | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| DGM | Dragon's Maze | 146 | 60 | 40 | 35 | 11 | 0 | 0 | 0 |
| GTC | Gatecrash | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| RTR | Return to Ravnica | 249 | 101 | 80 | 53 | 15 | 0 | 0 | 0 |
| M13 | Magic 2013 | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| AVR | Avacyn Restored | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| DKA | Dark Ascension | 158 | 64 | 44 | 38 | 12 | 0 | 0 | 0 |
| ISD | Innistrad | 249 | 107 | 67 | 59 | 16 | 0 | 0 | 0 |
| M12 | Magic 2012 | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| NPH | New Phyrexia | 165 | 60 | 60 | 35 | 10 | 0 | 0 | 0 |
| MBS | Mirrodin Besieged | 145 | 60 | 40 | 35 | 10 | 0 | 0 | 0 |
| SOM | Scars of Mirrodin | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| M11 | Magic 2011 | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| ROE | Rise of the Eldrazi | 228 | 100 | 60 | 53 | 15 | 0 | 0 | 0 |
| WWK | Worldwake | 145 | 60 | 40 | 35 | 10 | 0 | 0 | 0 |
| ZEN | Zendikar | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| M10 | Magic 2010 | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| ARB | Alara Reborn | 145 | 60 | 40 | 35 | 10 | 0 | 0 | 0 |
| CON | Conflux | 145 | 60 | 40 | 35 | 10 | 0 | 0 | 0 |
| ALA | Shards of Alara | 229 | 101 | 60 | 53 | 15 | 0 | 0 | 0 |
| EVE | Eventide | 180 | 60 | 60 | 60 | 0 | 0 | 0 | 0 |
| SHM | Shadowmoor | 282 | 121 | 80 | 81 | 0 | 0 | 0 | 0 |
| MOR | Morningtide | 150 | 60 | 40 | 50 | 0 | 0 | 0 | 0 |
| LRW | Lorwyn | 281 | 121 | 80 | 80 | 0 | 0 | 0 | 0 |
| 10E | Tenth Edition | 488 | 167 | 160 | 161 | 0 | 0 | 0 | 0 |
| FUT | Future Sight | 180 | 60 | 60 | 60 | 0 | 0 | 0 | 0 |
| PLC | Planar Chaos | 165 | 60 | 55 | 50 | 0 | 0 | 0 | 0 |
| TSP | Time Spiral | 281 | 121 | 80 | 80 | 0 | 0 | 0 | 0 |
| CSP | Coldsnap | 150 | 55 | 55 | 40 | 0 | 0 | 0 | 0 |
| DIS | Dissension | 180 | 60 | 60 | 60 | 0 | 0 | 0 | 0 |
| GPT | Guildpact | 165 | 55 | 55 | 55 | 0 | 0 | 0 | 0 |
| RAV | Ravnica: City of Guilds | 286 | 110 | 88 | 88 | 0 | 0 | 0 | 0 |
| 9ED | Ninth Edition | 660 | 220 | 220 | 220 | 0 | 0 | 0 | 0 |
| SOK | Saviors of Kamigawa | 165 | 55 | 55 | 55 | 0 | 0 | 0 | 0 |
| BOK | Betrayers of Kamigawa | 165 | 55 | 55 | 55 | 0 | 0 | 0 | 0 |
| UNH | Unhinged | 163 | 69 | 44 | 50 | 0 | 0 | 0 | 0 |
| CHK | Champions of Kamigawa | 287 | 110 | 89 | 88 | 0 | 0 | 0 | 0 |
| 5DN | Fifth Dawn | 165 | 55 | 55 | 55 | 0 | 0 | 0 | 0 |
| DST | Darksteel | 165 | 55 | 55 | 55 | 0 | 0 | 0 | 0 |
| MRD | Mirrodin | 286 | 110 | 88 | 88 | 0 | 0 | 0 | 0 |
| 8ED | Eighth Edition | 660 | 220 | 220 | 220 | 0 | 0 | 0 | 0 |
| SCG | Scourge | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| LGN | Legions | 145 | 55 | 45 | 45 | 0 | 0 | 0 | 0 |
| ONS | Onslaught | 331 | 110 | 111 | 110 | 0 | 0 | 0 | 0 |
| JUD | Judgment | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| TOR | Torment | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| ODY | Odyssey | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| APC | Apocalypse | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| 7ED | Seventh Edition | 660 | 220 | 220 | 220 | 0 | 0 | 0 | 0 |
| PLS | Planeshift | 146 | 55 | 44 | 47 | 0 | 0 | 0 | 0 |
| INV | Invasion | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| PCY | Prophecy | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| NEM | Nemesis | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| MMQ | Mercadian Masques | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| UDS | Urza's Destiny | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| 6ED | Classic Sixth Edition | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| ULG | Urza's Legacy | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| USG | Urza's Saga | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| UGL | Unglued | 83 | 33 | 22 | 28 | 0 | 0 | 0 | 0 |
| EXO | Exodus | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| STH | Stronghold | 143 | 55 | 44 | 44 | 0 | 0 | 0 | 0 |
| TMP | Tempest | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| WTH | Weatherlight | 167 | 62 | 55 | 50 | 0 | 0 | 0 | 0 |
| 5ED | Fifth Edition | 429 | 165 | 132 | 132 | 0 | 0 | 0 | 0 |
| VIS | Visions | 167 | 62 | 55 | 50 | 0 | 0 | 0 | 0 |
| MIR | Mirage | 330 | 110 | 110 | 110 | 0 | 0 | 0 | 0 |
| ALL | Alliances | 199 | 110 | 43 | 46 | 0 | 0 | 0 | 0 |
| HML | Homelands | 140 | 71 | 26 | 43 | 0 | 0 | 0 | 0 |
| REN | Renaissance | 122 | 48 | 74 | 0 | 0 | 0 | 0 | 0 |
| RIN | Rinascimento | 69 | 34 | 35 | 0 | 0 | 0 | 0 | 0 |
| CHR | Chronicles | 125 | 37 | 43 | 45 | 0 | 0 | 0 | 0 |
| BCHR | Chronicles Foreign Black Border | 125 | 37 | 43 | 45 | 0 | 0 | 0 | 0 |
| ICE | Ice Age | 363 | 121 | 121 | 121 | 0 | 0 | 0 | 0 |
| 4ED | Fourth Edition | 363 | 121 | 121 | 121 | 0 | 0 | 0 | 0 |
| 4BB | Fourth Edition Foreign Black Border | 363 | 121 | 121 | 121 | 0 | 0 | 0 | 0 |
| FEM | Fallen Empires | 187 | 121 | 30 | 36 | 0 | 0 | 0 | 0 |
| DRK | The Dark | 119 | 40 | 44 | 35 | 0 | 0 | 0 | 0 |
| SUM | Summer Magic / Edgar | 291 | 75 | 95 | 121 | 0 | 0 | 0 | 0 |
| LEG | Legends | 310 | 75 | 114 | 121 | 0 | 0 | 0 | 0 |
| FBB | Foreign Black Border | 291 | 75 | 95 | 121 | 0 | 0 | 0 | 0 |
| 3ED | Revised Edition | 291 | 75 | 95 | 121 | 0 | 0 | 0 | 0 |
| ATQ | Antiquities | 100 | 30 | 44 | 26 | 0 | 0 | 0 | 0 |
| ARN | Arabian Nights | 91 | 40 | 18 | 33 | 0 | 0 | 0 | 0 |
| 2ED | Unlimited Edition | 287 | 75 | 95 | 117 | 0 | 0 | 0 | 0 |
| LEB | Limited Edition Beta | 287 | 75 | 95 | 117 | 0 | 0 | 0 | 0 |
| LEA | Limited Edition Alpha | 285 | 74 | 95 | 116 | 0 | 0 | 0 | 0 |

## Edições com cartas impossíveis de tirar em booster

Nenhuma.

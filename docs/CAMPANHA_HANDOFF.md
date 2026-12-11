# Handoff: Modo Campanha

**Antes de tudo, leia `docs/CAMPAIGN_REFERENCE.md`** (a especificação completa do dono: god pack, kit inicial, Wildcard, economia, formatos, campeonatos). Depois este arquivo e `docs/CAMPANHA_PLANO.md`. Onde este handoff disser que a especificação "não está no repositório", isso está desatualizado: ela agora está nesse arquivo.

Branch de trabalho: **`feat/campaign`** (tudo da campanha vai nela até o fim).
Plano completo: `docs/CAMPANHA_PLANO.md`. Este arquivo diz onde paramos e o que fazer a seguir.

## Estado atual

- **Fase 1 (Fundação): feita.** Config única, RNG com seed, save com validação e migrações, importar/exportar, IndexedDB, tela `/campaign`.
- **Fase 2 (Cartas e boosters): feita, parcial.** Booster fiel ao `PackGenerator` do motor, cartas elegíveis, inventário (save v2), tela `/campaign/:id` para abrir boosters.
- **Fase 3 (Coleção e decks): feita.** Save v3 com `decks`, regras de deck, tela da coleção (`/campaign/:id/collection`) e editor (`/campaign/:id/decks/:deckId`). Verificada no navegador com dados reais.
- **Fase 4 (Loja e economia): feita, parcial.** Save v5 (carteira de Wildcards, boosters fechados com seed própria, loja do dia, contadores, pity do god pack, edições premiadas), kit inicial, god pack, Wildcard em booster, loja de boosters, loja do dia, compra com Wildcard, reciclagem e bônus de edição completa. Telas `/campaign/:id/shop` e `/campaign/:id/recycle`.
- **Fase 5 (Partida rápida): feita.** 5a inimigo selado (`core/enemyDeck.ts`), 5b ouro/histórico/partida em andamento (`core/quickMatch.ts`, save v6), 5c tela `/campaign/:id/quick` e integração com o jogo (`source=campaign` no `GameProvider`, `CampaignMatchTracker`).
- **Fase 6 (Objetivos e espólios): feita.** Save v7. Sorteio de 2 objetivos por partida (`core/objectives.ts`, tabela `OBJECTIVES` na config), progresso ao vivo durante o jogo, prêmios (ouro com multiplicador, Wildcard 70% comum / 30% incomum) e espólios (`core/spoils.ts`, `pendingSpoils` no save, painel `CampaignSpoilsPanel`).
- **Fase 7 (Campeonatos): feita.** Save v8. Faixas Bronze/Prata/Ouro (1x por dia local) e Semanal (1x por semana, segunda a domingo), chave de 8 jogadores (`core/tournament.ts`), inscrição/rodada/fechar (`core/tournamentPlay.ts`), partida de campeonato dentro de `finishQuickMatch`, tela `/campaign/:id/tournament`.
- **Fase 8: em andamento.** 8a (núcleo de missões e estatísticas, save v9) e 8b (telas `/campaign/:id/missions` e `/campaign/:id/stats`, botões e aviso do campeonato semanal na tela da campanha) feitas. 8c (Treino) e 8d (Limitado Expandido) feitas. Falta: polimento (animação de abertura, lista de desejos, imagens).
- Já está na `main` (PR 2, commit `6149e18`). O CI foi mergeado sem esperar terminar; confira se ficou verde.

## Decisões do dono (valem sempre)

- Lógica da campanha em **TypeScript no cliente**, pasta `client/src/campaign/`. Regras de Magic continuam só no motor Rust.
- Idiomas da campanha: **somente português e inglês** (`campaign.json` só em `en` e `pt`; os testes de paridade já isentam os outros idiomas).
- **Ouro inicial = 0** (`STARTING_GOLD`).
- **Wildcard: pesos 4, 3, 2, 1 para comum, incomum, rara, mítica** (`WILDCARD_RARITY_WEIGHTS` em `config/campaignConfig.ts`). Interpretei como peso de sorteio da raridade. **Ainda não está ligado a nenhuma lógica**; confirme com o dono se era isso (peso, preço ou quantidade).
- Rota base `/campaign`, nome visível "Campanha".

## Mapa do código (`client/src/campaign/`)

| Arquivo | Para quê |
|---|---|
| `config/campaignConfig.ts` | Todos os números do modo. Nada de número solto no código. |
| `core/rng.ts` | Sorteio puro com seed (estado é um número que vai no save). |
| `core/types.ts`, `core/save.ts` | Tipo do save, criação e validação. |
| `core/migrations.ts` | Tabela de migrações. **Subiu `SAVE_SCHEMA_VERSION`? Adicione a migração.** |
| `core/exchange.ts` | Importar/exportar arquivo `.json`. |
| `core/limitedPool.ts` | Tipos que espelham o `LimitedSetPool` do Rust (`draft-pools.json`). |
| `core/boosters.ts` | `generateBooster`: variante → folha → sorteio com pesos → reforço. |
| `core/eligibility.ts` | Cartas elegíveis e completude da edição. |
| `core/inventory.ts`, `core/openBoosters.ts` | Inventário e abertura de boosters no save. |
| `core/deck.ts` | Deck da campanha: limites (4 cópias por nome, side 15), validação contra o inventário, sugerir terrenos. |
| `core/saveDecks.ts`, `core/collection.ts` | Criar/apagar deck no save; catálogo de cartas, cartas que o jogador tem, filtros da coleção. |
| `core/sealed.ts`, `boosterOpening.ts`, `shop.ts`, `dailyShop.ts`, `wildcards.ts`, `recycle.ts`, `editionBonus.ts`, `rarity.ts` | Fase 4, todas puras. Cada booster tem seed própria fixada na criação; loja do dia sai de seed+dia (nada é guardado além do que foi comprado). |
| `CampaignStatusBar.tsx`, `useLimitedPools.ts` | Barra de ouro/Wildcards e hook que carrega as edições. |
| `persistence/cardFacts.ts` | Custo de mana/terreno por nome (vem do `scryfall-data.json` gerado). |
| `persistence/campaignDb.ts` | IndexedDB (migra e valida ao ler). |
| `persistence/limitedPools.ts` | Carrega `draft-pools.json` uma vez. |
| `store/campaignStore.ts` | Zustand: único lugar que lê relógio, sorteia seed e grava. |
| `client/src/pages/Campaign{List,Detail,Collection,Deck}Page.tsx` | Telas. |
| `client/src/i18n/locales/{en,pt}/campaign.json` | Textos. |

Regra de ouro: `core/` não importa React nem relógio; data/hora entram como parâmetro.

## Pendências da Fase 2

1. **God pack** e **kit inicial**: dependem da especificação (seção 7 do prompt original), que **não está no repositório**. Peça o texto ao dono antes de implementar. Não invente números.
2. **Ligar os pesos do Wildcard** quando a especificação definir como o Wildcard funciona.
3. **Filtro de molduras alternativas** nas cartas elegíveis (arte estendida, showcase): precisa do `scryfall-printings.json` (gerado por script; não existe no repositório).
4. ~~Relatório de elegíveis~~: feito em `docs/campanha-elegiveis.md` (177 edições, 46.843 cartas). **Limite dos dados:** `draft-pools.json` só tem cartas que saem em booster, então "impossível de obter" dá 0 e não prova que a edição é completável (promos, decks pré-montados e cartas de Commander não aparecem). Decidir com o dono se "completar a edição" = só cartas de booster. Regenerar: ver cabeçalho do relatório.
5. ~~Tela no navegador~~: verificada. Achou e corrigiu 3 bugs (chaves minúsculas do `draft-pools.json`, gravação que perdia cliques rápidos, função guardada em `useState`).

## Ajustes feitos pela referência (save v4)

- Wildcard: `WILDCARD_BOOSTER_CHANCE` (15%) e `WILDCARD_BOOSTER_RARITY_WEIGHTS` (50/25/15/10) na config. Ainda **não ligados** a nenhuma lógica (Fase 4).
- Deck tem `format` (só `limited`). Limitado = exatamente 40 cartas (básicos incluídos), todas de **uma edição** (a da primeira carta). Regras em `DECK_FORMAT_RULES`.
- Limite de cópias por nome com exceções em `COPY_LIMIT_EXCEPTIONS` (Relentless Rats etc. ilimitadas; Seven Dwarves 7).
- Sugerir terrenos: 17 de 40, 24 de 60, 40% nos outros; desconta terrenos não básicos; ao menos 1 básico por cor usada; mostra "antes → depois" e só aplica no rascunho.
- Editor trabalha num **rascunho** com Salvar/Descartar.
- Ainda faltam no editor: escolha de impressão, cartas compráveis com Wildcard, "mesma coleção" do Expandido.
- Imagens das cartas: só texto por enquanto.
- "Sugerir terrenos" só foi testado com dado simulado (precisa do `scryfall-data.json`, não gerado aqui).

## Como gerar os dados para testar no navegador

`./scripts/fetch-draft-sets.sh` (precisa de `data/mtgjson/SetList.json`: `curl -o data/mtgjson/SetList.json https://mtgjson.com/api/v5/SetList.json`), depois `cargo build --release -p draft-core --bin draft-pool-gen` e `./target/release/draft-pool-gen data/mtgjson/sets client/public/draft-pools.json`. O app inteiro pede os `.wasm` do motor (`src/wasm/`); sem `wasm-pack` dá para ver as telas da campanha apontando `@wasm/engine` e `@wasm/draft` para um stub num config temporário do Vite.

## Próximas fases (resumo; detalhes no plano)

4. **Loja e economia:** ouro, loja, loja do dia, Wildcards, reciclagem, edição completa.
5. **Partida rápida:** dificuldade + multiplicador de ouro (×0,8/0,9/1,0/1,1/1,2), deck selado do inimigo, integração com o motor (molde: `JumpstartPage.tsx`), fim de partida, abandono, histórico. **Risco:** pode exigir que o motor Rust exponha turnos/vida/mágicas conjuradas (então: bump de protocolo via `node scripts/protocol-versions.mjs bump game --reason "..."`).
6. Objetivos e espólios. 7. Campeonatos. 8. Missões, estatísticas, treino, Limitado Expandido, polimento.

## Como verificar (rodar dentro de `client/`)

```bash
pnpm install --frozen-lockfile
pnpm exec vitest run src/campaign --coverage.enabled=false
pnpm exec vitest run src/i18n --coverage.enabled=false
pnpm exec tsc -b --noEmit
pnpm exec eslint src/campaign src/pages/Campaign*.tsx
```

Estado na hora do handoff: testes da campanha e de idioma passando (351), `tsc` e `eslint` limpos.

## Regras do repositório que pegam a campanha

- `CLAUDE.md` manda não rodar `cargo build/test` direto se o Tilt estiver ativo; para o front, `pnpm` dentro de `client/` é ok.
- Frontend de campanha pode ter lógica (é meta-jogo), mas **regra de Magic nunca**. Se precisar de dado do jogo, o motor tem que expor.
- Testes novos de i18n: a namespace `campaign` só existe em `en`/`pt` (isenção em `src/i18n/resources.test.ts` e `src/i18n/__tests__/localeParity.test.ts`). Também está registrada em `src/test-setup.ts`, `src/i18n/index.ts` e `src/i18n/react-i18next.d.ts`.
- Envio para a `main`: este é um fork sem fila de merge; usar PR + merge pelo GitHub (`gh api`, REST).

## Fase 6: suposições e o que ficou de fora

- **"Antes do turno N"** usa o contador de turnos do jogo (os dois jogadores somam), que é o `turn_number` do evento `TurnStarted`.
- **Vida perdida** só conta dano (evento `DamageDealt`). Para "sem perder vida" exigimos também vida final >= 20 (`LIMITED_STARTING_LIFE`), o que pega perda por pagar vida.
- **Objetivo difícil sempre entrega Wildcard** (a carteira é única), então o plano B de 180g da referência nunca é usado e não foi implementado.
- **Espólio não escolhido**: a oferta fica no save e aparece de novo na tela da partida rápida (o jogador escolhe depois). Interpretei "concedida na próxima vez" assim; confirme com o dono.
- **Sorteio de objetivos** usa `save.id + quick.matchesStarted` (contador novo no save v7). Quem já tinha partida em andamento ao migrar fica sem objetivos nela.
- Gold dos objetivos entra na conta antes do multiplicador e arredonda uma vez só: `round((base + 1ª vitória + objetivos) × multiplicador)`.
- Aviso de edição completa vem do espólio (mostrado na tela). Prêmios de objetivo não entregam cartas, então não completam edição.
- Não feito: mostrar os objetivos antes de jogar (só aparecem durante a partida e no resultado).

## Fase 7: suposições e o que ficou de fora

- **Só existe o formato Limitado**, então o semanal sempre sorteia Limitado. A regra de ciclos (cada formato 1x por ciclo, nunca o mesmo duas semanas seguidas) está pronta e testada com 7 formatos; basta ampliar `TOURNAMENT_WEEKLY_FORMATS` quando houver mais.
- **Dificuldades das faixas:** Bronze = Fácil, Prata = Média, Ouro = Difícil, Semanal = Difícil (um degrau acima da Média; o "mais forte" só valeria se houvesse poucos degraus, e há 5).
- **Edição dos boosters do prêmio:** sorteada na inscrição (seed do save + número do campeonato) e mostrada na tela. A referência não diz de qual edição saem; é suposição minha.
- **Rival de cada rodada:** deck selado por seed `(save, campeonato, rodada)`, repetir a rodada dá o mesmo deck.
- **Mesas simuladas:** 50/50 por seed. Ao perder, o resto da chave é simulado para existir um campeão na tela.
- Desistir, fechar o app (3 h) ou perder elimina. Partida de campeonato não paga ouro, não tem objetivos nem espólios e não conta como partida rápida (Fase 8 deve contar só `tournament === false`).
- Um campeonato terminado fica no save até o jogador fechar (ou se inscrever em outro); o prêmio é pago na hora em que termina.
- Destaque do semanal na tela da campanha e missões de campeonato: feitos na Fase 8 (evento `tournamentFinished` já alimenta as missões).

## Fase 4: o que ficou de fora e suposições

- **Ouro só entra na Fase 5** (partidas). Até lá o jogador não tem como comprar nada; para testar a loja, edite `gold` no save (exportar/importar) ou nos testes.
- **Lista de desejos** (até 2000 cartas) e **cartas compráveis por Wildcard no editor de deck**: não feitos.
- **Loja do dia / Wildcard / reciclagem / edição completa** usam o catálogo de `draft-pools.json` (só cartas de booster). A referência quer todas as cartas jogáveis da edição, inclusive as que não saem em booster. Falta fonte de dados (MTGJSON completo por edição) e o filtro de molduras alternativas.
- **God pack** (`GOD_PACK` na config): 15 cartas raras/míticas, 3 em foil, 13,5% de mítica por carta. É suposição minha; a referência só diz "raras e míticas, algumas em foil".
- Booster do kit conta para a chance de Wildcard (15%), mas não para o pity do god pack.
- Reciclar repetidas conta cópias acima de 4 **por impressão** (não por nome) e usa cópias normais antes das foil.
- Animação de abertura: só lista com "Nova!", "Pacote Divino!" e aviso de Wildcard; leque/rasgar/som ficam para o polimento.
- Saves v4 antigos migram sem boosters nem kit (começam com ouro e inventário que já tinham). A abertura gratuita por edição foi removida.

## Fase 8b: o que foi feito e suposições

- `CampaignMissionsPage`: mostra o quadro de hoje (renovado na hora pela função pura `refreshMissions`), progresso, prêmio e botão Coletar (só habilitado com a meta cumprida). A mensagem de recusa vem de `missions.refusals.*`.
- `CampaignStatsPage`: só exibe o que `computeStats` devolve; nenhum cálculo no componente além de arredondar a taxa de vitória para porcentagem.
- Aviso "campeonato semanal aberto" na tela da campanha usa `tierAvailable` (semanal ainda não disputado nesta semana).
- Texto do prêmio de booster não diz a edição (ela é sorteada ao coletar); depois de coletar, o jogador vê os boosters na prateleira.

## Fase 8c: Treino

- Rota `/campaign/:id/training`. Mesmo fluxo da partida rápida (deck, dificuldade, inimigo sorteado), mas **sem bônus de ouro** e sem nada gravado.
- `CampaignLaunch.training = true`; `startTraining` na store **não escreve no save** (sem `activeMatch`, ouro, histórico, objetivos, espólios nem missões). O `CampaignMatchTracker` não liquida a partida e só mostra "Voltar ao treino" ao fim; "Revanche" na tela de fim de jogo também volta ao treino.
- Sortear o inimigo ainda avança o contador de inimigos do save (é o que faz "sortear outro" dar outro deck); fora isso o save fica igual.
- Suposição: o Treino aceita as 5 dificuldades (a referência diz "em qualquer dificuldade"); não há bloqueio durante uma partida rápida em andamento, pois as duas não se tocam.
- Teste instável observado: `CampaignDetailPage.test.tsx` ("8 cards in your collection") falhou 1 de 4 vezes isolado; não investigado.

## Fase 8d: Limitado Expandido

- Formato do deck passa a ser escolhido ao criar o deck (detalhe da campanha): Limitado (40 cartas, uma edição) ou Expandido (60 cartas, um **grupo** de edições). Regras em `DECK_FORMAT_RULES` (`scope: "edition" | "group"`). Sem mudança de versão do save (`deck.format` já existia e a validação aceita qualquer formato da tabela).
- Tabela de grupos: `config/expandedGroups.ts`. Os 5 primeiros são os exemplos da referência; **os outros 20 (Ravnica, Innistrad, Theros etc.) são suposição minha pelo mesmo critério (mesmo bloco)**; revise. Edição fora da tabela vale sozinha. Ajudas em `core/editionGroups.ts`.
- Inimigo: `ENEMY_DECK.formats` (Limitado 6 boosters/23 magias/40; Expandido 9 boosters/36 magias/60, números meus, escalados 1,5x). O Expandido abre os boosters alternando entre as edições do grupo sorteado; `EnemyDeck.setCode` vira "MRD+DST".
- Partida rápida e treino sorteiam o inimigo no formato do deck escolhido (sorteia de novo ao trocar de deck de formato). Campeonato: o rival segue o formato do deck inscrito (`Tournament.format`); o semanal agora alterna Limitado e Expandido (`TOURNAMENT_WEEKLY_FORMATS`) e exige deck do formato da semana.
- `MatchRecord.format` agora vem do deck da partida (Limitado se o deck foi apagado).
- Não feito: reciclagem/edição completa continuam por edição (não por grupo); o editor de deck não filtra cartas por grupo (só recusa ao adicionar); `Sugerir terrenos` já usa 24 de 60.

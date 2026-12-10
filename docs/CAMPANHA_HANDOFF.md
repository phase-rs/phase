# Handoff: Modo Campanha

Branch de trabalho: **`feat/campaign`** (tudo da campanha vai nela até o fim).
Plano completo: `docs/CAMPANHA_PLANO.md`. Este arquivo diz onde paramos e o que fazer a seguir.

## Estado atual

- **Fase 1 (Fundação): feita.** Config única, RNG com seed, save com validação e migrações, importar/exportar, IndexedDB, tela `/campaign`.
- **Fase 2 (Cartas e boosters): feita, parcial.** Booster fiel ao `PackGenerator` do motor, cartas elegíveis, inventário (save v2), tela `/campaign/:id` para abrir boosters.
- **Fases 3 a 8: não começadas.**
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
| `persistence/campaignDb.ts` | IndexedDB (migra e valida ao ler). |
| `persistence/limitedPools.ts` | Carrega `draft-pools.json` uma vez. |
| `store/campaignStore.ts` | Zustand: único lugar que lê relógio, sorteia seed e grava. |
| `client/src/pages/CampaignListPage.tsx`, `CampaignDetailPage.tsx` | Telas. |
| `client/src/i18n/locales/{en,pt}/campaign.json` | Textos. |

Regra de ouro: `core/` não importa React nem relógio; data/hora entram como parâmetro.

## Pendências da Fase 2

1. **God pack** e **kit inicial**: dependem da especificação (seção 7 do prompt original), que **não está no repositório**. Peça o texto ao dono antes de implementar. Não invente números.
2. **Ligar os pesos do Wildcard** quando a especificação definir como o Wildcard funciona.
3. **Filtro de molduras alternativas** nas cartas elegíveis (arte estendida, showcase): precisa do `scryfall-printings.json`. Hoje só tira terrenos básicos e repetições.
4. **Relatório `docs/campanha-elegiveis.md`** (edição → total, por raridade, cartas impossíveis de obter). Precisa de dados reais: `client/public/draft-pools.json` é gerado (gitignored) por `crates/draft-core/src/bin/draft_pool_gen.rs` e `scripts/fetch-draft-sets.sh` (precisa de `data/mtgjson/SetList.json` via `./scripts/gen-card-data.sh`). O MTGJSON é acessível pela rede da sessão.
5. **Nunca testei a tela no navegador de verdade** (só testes automáticos). Gere o `draft-pools.json`, rode o app e confira `/campaign` e `/campaign/:id`.

## Próximas fases (resumo; detalhes no plano)

3. **Coleção e decks:** tela da coleção por edição, editor de deck (máx. 4 cópias, sideboard 15), sugerir terrenos. Decks da campanha ficam **dentro do save**, só com cartas do inventário (não misturar com "Meus Decks").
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

Estado na hora do handoff: 53 testes da campanha passando, `tsc` e `eslint` limpos, 270 testes de idioma passando.

## Regras do repositório que pegam a campanha

- `CLAUDE.md` manda não rodar `cargo build/test` direto se o Tilt estiver ativo; para o front, `pnpm` dentro de `client/` é ok.
- Frontend de campanha pode ter lógica (é meta-jogo), mas **regra de Magic nunca**. Se precisar de dado do jogo, o motor tem que expor.
- Testes novos de i18n: a namespace `campaign` só existe em `en`/`pt` (isenção em `src/i18n/resources.test.ts` e `src/i18n/__tests__/localeParity.test.ts`). Também está registrada em `src/test-setup.ts`, `src/i18n/index.ts` e `src/i18n/react-i18next.d.ts`.
- Envio para a `main`: este é um fork sem fila de merge; usar PR + merge pelo GitHub (`gh api`, REST).

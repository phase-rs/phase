# Plano: Modo Campanha (sem mapa)

> **Leia primeiro `docs/CAMPAIGN_REFERENCE.md`.** É a especificação original do dono (regras e números do modo) e a base de tudo. Este plano só registra decisões e andamento; se algo aqui divergir da referência, a referência manda, a menos que o dono diga o contrário.

Status: **Fases 1, 2 e 3 implementadas, 4 em parte (sem lista de desejos; ouro só entra na Fase 5) (2 parcial: falta god pack e kit inicial; ouro inicial = 0 e pesos do Wildcard 4/3/2/1 já na config, ainda não usados)**; Fases 5–8 pendentes. Base: o prompt de especificação do Modo Campanha.

## 1. Decisões já tomadas

| Decisão | Escolha | Motivo |
|---|---|---|
| Onde mora a lógica | **TypeScript no cliente**, pasta nova `client/src/campaign/` | A campanha é um meta-jogo (loja, saves, sorteios), não regra de Magic. O save já fica no navegador. |
| Regras de Magic | Continuam 100% no motor Rust | Nada de regra de jogo vai para a campanha. |
| Escopo desta rodada | Só este plano | Revisão antes de qualquer código. |

> Aviso: o `CLAUDE.md` do repositório manda "toda lógica no motor Rust". A campanha foge disso de propósito (só para o meta-jogo). Se algum dia houver servidor/multiplayer da campanha, a lógica precisará migrar para Rust.

## 2. O que o phase já tem (e vamos reaproveitar)

- **Stack:** Rust (motor, IA) + WASM + React 19 / TypeScript / Vite / Tailwind 4 / Framer Motion / zustand / react-router 7. Testes de front com **vitest**.
- **Persistência local:** pacotes `idb` e `idb-keyval` já instalados e usados (`gamePersistence.ts`, `feedPersistence.ts`, `customSleeves.ts`). `fflate` já existe (compressão).
- **Dificuldade da IA** (`client/src/constants/ai.ts`, `crates/phase-ai/src/config.rs`): 5 níveis selecionáveis, do mais fácil ao mais difícil: **VeryEasy, Easy, Medium (padrão), Hard, VeryHard**. Existe também `CEDH`, que é modo de mesa inteira e **não** entra na campanha. Multiplicadores de gold: ×0,8 / ×0,9 / ×1,0 / ×1,1 / ×1,2.
- **Dados de booster:** o crate `draft-core` já modela booster por edição (`LimitedSetPool`: variantes de pacote, "folhas" por raridade, foil, terrenos básicos, `booster_eligible`), vindo do MTGJSON. Dá para gerar boosters fiéis por edição sem inventar modelo. Ver `crates/draft-core/src/set_pool.rs` e `pack_generator.rs`.
- **Catálogo de edições e cartas:** `scryfall-sets.json`, `set-list.json`, `scryfall-printings.json`, `draft-pools.json` (arquivos listados em `data-files.json`, **gerados por scripts**, não versionados). Dão código, nome, data, raridade e número de colecionador.
- **Imagens:** serviço Scryfall com cache já existe (`client/src/services/scryfall.ts`, `visualPacks`).
- **Iniciar partida contra a IA:** padrão do `JumpstartPage.tsx` (grava `saveActiveGame`, navega para `/game/:id?mode=ai&format=Limited...` com `aiSeats[].difficulty`). É o molde para "Partida rápida".
- **Decks:** `deckParser`, `savedDeckProjection`, `presets`, formato Limited já suportado; `formatRegistry` e `deckCompatibility` para legalidade.
- **Rotas:** `App.tsx` (react-router), layout `AppShell`.

## 3. O que falta (a construir)

Tudo do modo: config única, RNG com seed, tipos do save, persistência/migração/importar/exportar, geração de booster com god pack e Wildcard, coleção por edição, editor de deck da campanha (limites de 4 cópias, sideboard 15, sugerir terrenos), loja, reciclagem, partida rápida (inimigo selado), objetivos/espólios, campeonato, missões, estatísticas.

## 4. Onde cada peça vai morar

```
client/src/campaign/
  config/campaignConfig.ts     # TODOS os números (seção 5 do prompt)
  config/expandedGroups.ts     # grupos do Limitado Expandido (dados)
  core/rng.ts                  # RNG com seed (puro)
  core/types.ts                # tipos do save
  core/economy.ts              # gold, multiplicador, bônus (puro)
  core/boosters.ts             # booster, god pack, Wildcard (puro)
  core/collection.ts           # elegíveis, completude (puro)
  core/recycle.ts, shop.ts, deck.ts, enemyDeck.ts,
  core/objectives.ts, tournament.ts, missions.ts, stats.ts
  persistence/                 # IndexedDB + versão + migrações + import/export
  store/campaignStore.ts       # zustand (ponte entre puro e UI)
  pages/                       # telas
  __tests__/                   # vitest nas funções puras
client/src/pages/Campaign*.tsx  # entradas das rotas (/campaign/...)
```

Regra de ouro: `core/` não importa React nem relógio. Data/hora entram como parâmetro (o "dia local" vem de fora), assim os testes são determinísticos.

## 5. Adaptações do motor (tabela da seção 18 do prompt)

| Peça | Escolha |
|---|---|
| Deck selado da CPU | Algoritmo da seção 11 do prompt, implementado em TS puro; usa as folhas do `draft-pools`. (Existe `phase-ai/draft_eval.rs`/`deck_profile.rs`; vou avaliar na Fase 5 se dá para reaproveitar via WASM para a nota de cartas. Padrão: nota própria por raridade, custo, P/T e palavras-chave.) |
| Qualidade de cartas | Nota própria (sem dado de ranking de draft no repo). |
| Dificuldade da IA | Os 5 níveis acima, sem criar nenhum. |
| Modelo de booster | `LimitedSetPool` (MTGJSON). Fallback: modelo padrão da seção 7. |
| Cartas elegíveis | Ver seção 6 abaixo. |
| Legalidade por formato | Fase posterior; começa só Limitado e Limitado Expandido. |
| Estatísticas da partida (turnos, vida, mágicas) | **A verificar na Fase 5/6:** qual evento/estado o motor expõe ao fim da partida. Se faltar, o engine precisa expor (não calcular no front, conforme CLAUDE.md). |

## 6. Critério de "carta elegível" (proposta, para você validar)

Uma carta é elegível se, em `scryfall-printings.json` / `draft-pools.json` da edição:
1. é impressão **normal** (borda e moldura padrão; sem `frame_effects` de showcase/extended art, sem `full_art` alternativa, sem promo de arte alternativa);
2. o motor consegue jogar (existe em `card-data.json` com texto interpretado);
3. **não** é ficha (token), carta de arte, carta fora do jogo (ex.: Un-cards injogáveis) nem **terreno básico**;
4. conta **uma vez** por (edição, número de colecionador);
5. inclui cartas de deck pré-montado e promo de edição se forem normais.

**Não consegui calcular quantas cartas isso dá por edição**, porque esses JSONs são gerados por script (`scripts/gen-card-data.sh`, `fetch-draft-sets.sh`) e não estão no repositório. Na Fase 2 gero um relatório `docs/campanha-elegiveis.md` (edição → total, por raridade, e lista de cartas impossíveis de obter) para você validar. Edições "impossíveis de completar" serão listadas lá.

## 7. Riscos e pontos de atenção

1. **Dados gerados:** boosters, elegíveis e imagens dependem de arquivos gerados. Preciso rodar os scripts de dados (ou ler de onde o app já os baixa) para testar. Testes unitários usarão fixtures pequenas.
2. **Fim de partida:** preciso confirmar como o cliente descobre vencedor/derrota e como ler turnos/vida/mágicas conjuradas (objetivos). Pode exigir o motor expor esses números.
3. **Deck da campanha vs. decks salvos do phase:** o phase já tem "Meus Decks". A campanha precisa de decks **só com cartas do inventário**, então terá armazenamento próprio dentro do save (não mistura com os decks globais).
4. **Protocolo:** não mexo no protocolo do motor nesta etapa, então sem bump de versão. Se a Fase 5/6 exigir novo campo do motor, será um bump separado via `scripts/protocol-versions.mjs`.
5. **Regras do CLAUDE.md:** não rodar `cargo build/clippy/test` direto se o Tilt estiver ativo; usar logs do Tilt. Para o front: `pnpm type-check`/`pnpm test` dentro de `client/`.

## 8. Fases (iguais às do prompt)

1. **Fundação (feita):** config única, RNG com seed, tipos do save, persistência + migração + importar/exportar, tela Campanhas.
2. **Cartas e boosters:** catálogo/elegíveis (+ relatório), boosters (normal, god pack, Wildcard), kit inicial, inventário, abertura simples.
3. **Coleção e decks (feita):** tela da Coleção, editor de deck (Limitado), sideboard, sugerir terrenos.
4. **Loja e economia:** gold, loja, loja do dia, Wildcards, reciclagem, edição completa.
5. **Partida rápida (feita):** dificuldade + multiplicador, inimigo selado, integração com o motor, fim de partida, abandono, histórico.
6. **Objetivos e espólios (feita).**
7. **Campeonatos (feita)** (diários e semanal).
8. **Missões, estatísticas, treino**, Expandido e demais formatos, polimento.

Cada fase fecha com testes passando, app abrindo e commit.

## 9. Perguntas em aberto (preciso de você só se discordar)

- Fase 1 usa rota base `/campaign`. OK?
- Nome visível do modo na interface: "Campanha". OK?
- Idioma da interface da campanha: **somente português e inglês** (decisão do dono). Os testes de paridade de idiomas isentam a namespace `campaign` dos outros 7 idiomas.

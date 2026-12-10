# Prompt: implementar o "Modo Campanha" (sem mapa) no meu fork do phase

## 0. Quem você é e como trabalhar

Você é um engenheiro sênior trabalhando no repositório **`magic`**, meu fork do **phase** (um motor de Magic: The Gathering, com
regras, IA e interface). Sua missão: **recriar a experiência do "Modo Campanha" de outro projeto meu (`tcg_emulator`), mas numa
versão mais enxuta e SEM o mapa**. Só ficam as **partidas rápidas** e os **campeonatos**, mais tudo o que dá sentido a eles
(coleção, boosters, gold, decks, loja).

Este documento descreve em detalhe as regras e os números. **Os números são ponto de partida**: copie-os para um único arquivo de
configuração, para eu ajustar depois sem mexer em código.

### Como trabalhar (nesta ordem)

1. **Antes de escrever código, explore o repositório.** Leia o `README`, o `CLAUDE.md` (se existir), a estrutura de pastas, como o
   motor representa cartas/decks/partidas, **como a IA joga e quais níveis de dificuldade ela já tem**, como o cliente (interface)
   conversa com o motor, como telas e rotas são organizadas, e que formatos de deck e dados de cartas já existem. Descubra a stack
   de verdade (pode ser Rust + TypeScript, pode ser tudo JavaScript): **não presuma**.
2. **Escreva um plano curto** (`docs/CAMPANHA_PLANO.md`): o que já existe e será reaproveitado, o que falta, onde cada peça nova
   vai morar e as adaptações escolhidas (seção 18). Se houver uma decisão minha que mude muito o trabalho, **pergunte antes**
   (poucas perguntas, objetivas). Se for detalhe, decida e registre no plano.
3. **Entregue em fases** (seção 19). Ao fim de cada fase: testes passando, o app abrindo, e um commit claro.
4. **Regra de ouro de arquitetura:** a lógica do modo (economia, sorteios, campeonato) deve ser **funções puras e determinísticas**
   (mesma entrada e mesma seed dão o mesmo resultado), separadas da interface e testadas sozinhas. Toda aleatoriedade vem de uma
   **seed** (número inicial do sorteio) guardada no save; recarregar o save nunca pode "re-sortear" um resultado (booster, loja do
   dia, inimigo, chave de campeonato).
5. Siga as convenções do repositório. Trabalhe numa branch própria. **Não abra Pull Request** a menos que eu peça.

---

## 1. A ideia do modo

Um jogo de **colecionador**: não existe deck pronto. O jogador cria uma campanha (um "save"), escolhe uma edição, abre um kit de
boosters, monta um deck **só com as cartas que tem** e joga partidas contra a CPU. As partidas pagam **gold** (moeda do modo), e o
gold compra mais boosters e cartas, ampliando a coleção.

```
criar campanha → abrir kit inicial → montar deck → jogar (partida rápida ou campeonato)
      ↑                                                  │
      └── comprar boosters/cartas, reciclar ←──────── gold e prêmios
```

### O que fica DE FORA (não implemente, nem deixe rastro na interface)

- **Mapa** e tudo dele: regiões, andares, nós, chefes (planeswalkers), relíquias, eventos, descanso, "runs", Ascensão, batedor,
  medalhas de região, loja regional, elites.
- **Collector booster** (não existe; só o booster normal).
- **Calor (heat)** e qualquer modificador de partida que endureça ou facilite o jogo.
- **Variantes** (borderless, showcase, extended art, Secret Lair...). Só cartas **normais**; no máximo **foil** (acabamento).
- **Nível (1 a 10)** de inimigo ou de deck, **rating oculto**, **ranks**, "forma" e "misericórdia". A força do inimigo vem **só da
  dificuldade da IA que o phase já tem** (seção 11).
- **Desafios do dia/semana** (eram lutas de chefe com modificadores).

### O que fica (o núcleo)

Saves múltiplos · kit inicial · boosters normais (com god pack) · coleção por edição · decks com formatos · loja de boosters · loja
do dia · Wildcards · reciclagem · **partida rápida** com bônus de gold por dificuldade · objetivos de partida · espólios ·
**campeonatos** (diários e semanal) · missões diárias/semanais · bônus (primeira vitória do dia, edição completa) · histórico e
estatísticas · partida em andamento/abandono.

---

## 2. Glossário

- **Save / campanha:** um arquivo de progresso. O jogador pode ter vários.
- **Edição:** um set de Magic (ex.: Lorwyn, Modern Horizons 3), com código curto (LRW, MH3).
- **Seed:** número que fixa um sorteio. Mesma seed = mesmo resultado.
- **Wildcard:** moeda de uma raridade (comum, incomum, rara, mítica) que compra **qualquer carta** daquela raridade.
- **God pack:** pacote raro com só raras e míticas.
- **Foil:** acabamento brilhante da mesma carta (não é carta nova).
- **Carta elegível:** carta que existe na coleção do modo (definição na seção 6).

---

## 3. Save e persistência

- Vários saves por usuário, cada um com id, nome, datas e **seed** própria.
- Persistência **local** (IndexedDB ou o que o repositório já usar), em formato **não legível por humanos** (comprimido/binário),
  com **campo de versão** do esquema e função de **migração**. Sem checksum nem assinatura (não há proteção contra adulteração, e
  tudo bem).
- **Exportar** o save (arquivo) e **importar** (só o arquivo do jogo). Ao importar, validar: versão, cartas inexistentes, edições
  fora da lista, gold negativo, decks com cartas fora do inventário.
- Opcional/depois: exportar planilha somente leitura (CSV) da coleção.

Conteúdo mínimo do save:

| Campo | O que é |
|---|---|
| `seed`, `version`, `createdAt`, `updatedAt` | básicos |
| `gold` | moeda |
| `inventory` | cartas possuídas, por impressão (edição + número do colecionador), com cópias normais e foil |
| `sealedBoosters` | boosters fechados (edição, seed de cada um) |
| `decks` | decks (nome, formato, cartas, sideboard) |
| `wildcards` | `{ common, uncommon, rare, mythic }`: **uma carteira só**, vale em qualquer edição |
| `shop` | estado da loja do dia (dia, ofertas, comprados) |
| `matches` | `{ played, won }` |
| `history` | últimas 200 partidas (data, resultado, deck, formato, inimigo, dificuldade, gold) |
| `counters` | contadores usados nas seeds: inimigos, boosters abertos, reciclagens, campeonatos... |
| `godPackPity` | boosters abertos desde o último god pack |
| `firstWinDay` | último dia local com vitória (bônus diário) |
| `lastQuickDifficulty` | última dificuldade escolhida na partida rápida |
| `tournament`, `tournamentDays` | campeonato em andamento (ou nulo); último dia/semana de cada faixa |
| `pendingMatch` | partida em andamento (seção 15) |
| `pendingSpoils` | espólios a escolher |
| `missions` | missões do dia e da semana |
| `claimedEditions` | edições já premiadas por completude |

---

## 4. Começar uma campanha

1. O jogador escolhe **uma edição** (seção 6).
2. Recebe o **Kit de Pre Release**: **12 boosters normais** daquela edição + **7 Wildcards** (4 comuns, 2 incomuns, 1 rara). O kit
   **não é vendido**. Nunca vem god pack no kit.
3. Abre os boosters (fluxo da seção 7) e monta o primeiro deck com o que veio.

Gold inicial: 0.

---

## 5. Economia: gold

### Ganhos (já com o corte de **−40%** aplicado em relação ao jogo original; o valor original está entre parênteses só para você
conferir a conta)

| Fonte | Valor (Médio) |
|---|---|
| Vitória em partida rápida, dificuldade **Média** | **270g** (era 450) |
| Derrota em partida rápida | **60g** (era 100) |
| **Primeira vitória do dia** (dia local do aparelho; campeonato não conta) | **+1200g** (era 2000) |
| Objetivo de partida fácil / médio (só na vitória) | **60g / 120g** (era 100 / 200) |
| Objetivo difícil | 1 Wildcard (se não puder entregar: 180g, era 300) |
| Edição completa (1x por edição, seção 6) | **600g + 3 boosters** (era 1000g + collector) |
| Campeonato | prêmios por colocação, seção 14 (todos já com −40%) |
| Missões | seção 16 (já com −40%) |

**Multiplicador por dificuldade (partida rápida)**: o gold que uma partida rápida paga (vitória, derrota, bônus da primeira
vitória do dia e objetivos em gold) é multiplicado por um fator que depende da dificuldade escolhida (seção 11):
**Média = ×1,0 (+0%)**; **cada nível acima da Média = +10%**; **cada nível abaixo da Média = −10%**. Exemplo com 5 níveis do phase
(Muito fácil, Fácil, Média, Difícil, Muito difícil): ×0,8 / ×0,9 / ×1,0 / ×1,1 / ×1,2. Arredonde o resultado final para
inteiro. O fator vale só para a partida rápida (não para campeonato, missões nem bônus de edição).

Não há mais gold por "nível do inimigo". Tudo o que o jogo paga está nesta tabela.

### Gastos (**preços de loja NÃO mudam**)

| Item | Preço |
|---|---|
| Booster (1) | **250g** |
| 10 boosters da mesma edição | **2125g** (15% de desconto) |
| Booster de edição aleatória | **125g** (cada pacote vem de uma edição sorteada) |
| 10 aleatórios | **1060g** |
| Carta da loja do dia | comum 200g · incomum 250g · rara 300g · mítica 350g; **foil ×2** |
| Inscrição de campeonato | 200g / 400g / 800g / 1000g (seção 14; **não** foi reduzida, é custo, não ganho) |

**Não existe venda de cartas.** O gold só entra por partidas, bônus, missões e campeonatos. A reciclagem não custa gold.

---

## 6. Edições, cartas elegíveis e coleção

- A campanha original usa 119 edições (Eighth Edition até 2026, sem as de Commander). No `magic`, **use o catálogo que o motor/dados
  já têm** e defina uma lista configurável de edições "jogáveis". Cada edição precisa de: código, nome, data, tipo e a lista de
  cartas (raridade e número do colecionador).
- **Carta elegível (regra nova, diferente do original):** a Coleção contém **todas as cartas elegíveis** de cada edição, e **não só
  as que saem em booster**. Elegível = qualquer carta **normal** que o motor consegue jogar, uma por (edição, número do
  colecionador), incluindo as que só vêm em deck pré-montado, promos de edição e afins, **exceto**: variantes (arte/moldura
  alternativa), fichas (tokens), cartas de arte, cartas fora do jogo e terrenos básicos (que são grátis). No plano, escreva
  exatamente o critério que você aplicou e quantas cartas isso dá por edição, para eu validar.
- Consequência: algumas cartas **não saem em nenhum booster**. Elas só se obtêm por **Wildcard**, **loja do dia**, **espólio** e
  **reciclagem** (que sorteia entre as cartas elegíveis da raridade seguinte, da mesma edição). Os boosters continuam gerando só o
  que o modelo de booster da edição permite.
- **Edição completa** = o jogador tem pelo menos 1 cópia (normal ou foil) de **toda carta elegível** da edição. Paga 600g + 3
  boosters, uma vez por edição. **Não existe "edição perfeita"** (era a das variantes). Como "completa" agora é mais difícil,
  deixe o prêmio configurável e me avise se alguma edição ficar impossível de completar (ex.: carta que não consegue ser obtida
  de nenhuma forma).
- Raridades: comum, incomum, rara, mítica (+ `special`, tratada como rara; terreno básico é grátis).

### Tela da Coleção

- Progresso **por edição** (ex.: "Lorwyn: 132/310, 43%"), com opção "Todos" para ver todas as edições juntas. Dentro da edição:
  possuídas (com quantidade, normal e foil separados) e faltantes (esmaecidas).
- Filtros: possuídas/faltantes, raridade, cor, tipo, formato, texto de regras; busca por nome e por edição (nome ou código);
  ordenação por número, nome ou raridade. **Sem filtro de variantes.**
- **Lista de desejos** (até 2000 cartas): a carta sai da lista quando é comprada com Wildcard.

---

## 7. Boosters

- **Só o booster normal:** 15 cartas (alguns modelos têm 14), seguindo o modelo da edição. Se o motor não tiver modelo por edição,
  use o padrão: ~10 comuns, 3 incomuns, 1 slot de rara/mítica (13,5% de chance de mítica), 1 terreno ou carta extra; um pouco de
  foil. **Sem variantes**: se o modelo traz versões alternativas, use a versão normal.
- **God pack:** só raras e míticas, algumas em foil. **1 em 100** boosters; **garantido** após **300** sem um (contador no save).
  **Nunca** no kit inicial nem nos decks da CPU. Animação e aviso "Pacote Divino!".
- **Wildcard no booster:** **15%** dos boosters abertos trazem 1 Wildcard; a raridade é 50% comum, 25% incomum, 15% rara, 10%
  mítica. Decidido pela seed do booster.
- **Seed na compra:** cada booster ganha uma seed **no momento da compra**; recarregar o save não re-sorteia.
- Boosters comprados ficam **fechados** no inventário (agrupados por edição, com contagem): abrir **agora ou depois**, **um por
  vez**, **todos de uma vez** ou uma **quantidade**.
- **Experiência de abertura** (importante para a sensação do jogo): pacote em destaque com a arte da edição → rasgar com som →
  cartas em leque → revelação carta a carta (raridade mais alta por último; rara/mítica com destaque; foil com brilho) → selo
  **"Nova!"** em carta que o jogador não tinha → visão final com zoom → "Próximo"/"Concluir". No modo "todos de uma vez": animação
  curta e um **resumo**. Sempre dá para **pular a animação**; respeitar `prefers-reduced-motion`; volume/mudo; pré-carregar
  imagens. Faça uma versão simples primeiro e capriche depois.

---

## 8. Decks e formatos

- Vários decks por save, **só com cartas do inventário**. **Terreno básico é grátis** (qualquer quantidade).
- **4 cópias** por carta (por nome, somando impressões e foil). Exceções clássicas: cartas que aceitam qualquer quantidade
  (Relentless Rats, Shadowborn Apostle, Rat Colony, Persistent Petitioners, Dragon's Approach) e Seven Dwarves (limite 7).
- **Sideboard** de até **15 cartas**.
- O editor usa um **rascunho** até o jogador clicar em Salvar. Clicar numa carta do deck abre a **escolha de impressão** (outras
  edições da mesma carta; as que o jogador não tem ficam em cinza).
- **Sugerir terrenos** (botão): conta os símbolos de mana coloridos no custo das mágicas (terreno não conta; símbolo híbrido vale
  meio para cada cor) e divide os básicos na mesma proporção, com pelo menos 1 de cada cor usada. Quantidade: 17 terrenos num deck
  de 40; 24 num de 60; 40% em outros tamanhos; descontando terrenos não básicos já no deck. Mostra um resumo (antes → depois) antes
  de aplicar; só altera o rascunho.
- O editor também lista cartas que o jogador **não tem, mas pode comprar com Wildcard** (filtradas pelo formato).

### Formatos (o formato é **do deck**; deck sem formato salvo = Limitado)

| Formato | Regra do deck | Inimigo |
|---|---|---|
| **Limitado** (padrão) | exatamente **40** cartas, até 4 cópias, **todas da mesma edição** (básicos grátis à parte) | deck selado de 40 cartas de uma edição |
| **Limitado Expandido** | exatamente **60**, até 4 cópias, todas da mesma **coleção** (grupo de edições do mesmo bloco/mundo) | deck de 60 de uma coleção sorteada |
| Standard / Pioneer / Modern / Pauper | 60 cartas, até 4 cópias, só cartas legais no formato, sem a banlist | deck construído de 60 do formato |
| Competitive Brawl | 60 com comandante, 1 cópia (exceto básicos), identidade de cor do comandante | deck de 60 com comandante; partida Brawl de verdade |

- **Implementação sugerida:** comece **só com Limitado** e Limitado Expandido. Os formatos "construídos" dependem de **listas de
  legalidade** por carta (Scryfall tem); entram numa fase posterior, e **só os formatos que o motor do phase já suporta**.
- **Grupos do Limitado Expandido:** tabela de edições do mesmo bloco/mundo (ex.: Mirrodin = MRD+DST+5DN; Lorwyn =
  LRW+MOR+SHM+EVE+ECL; Zendikar = ZEN+WWK+ROE; Time Spiral = CSP+TSP+PLC+FUT+TSR; Core 2010–2012 = M10+M11+M12). Uma edição sem
  grupo vale sozinha. Tabela num único arquivo de dados.

---

## 9. Loja

- **Loja de boosters:** preços da seção 5. Todo booster comprado entra **fechado** no inventário; ao comprar pode escolher "abrir
  agora" ou "guardar".
- **Loja do dia:** **10 cartas aleatórias** (entre as cartas elegíveis), as mesmas o dia inteiro (sorteio determinístico por dia
  + save; sem re-roll). Raridade com pesos comum 50 / incomum 30 / rara 15 / mítica 5; cada carta tem 20% de ser foil. Mostrar quais
  já foram compradas no dia. Dia = dia local do aparelho.

---

## 10. Wildcards e reciclagem

### Wildcards

- Uma carteira só (`common/uncommon/rare/mythic`), vale em **qualquer edição**.
- Compra **1 cópia (normal, nunca foil)** de **qualquer carta elegível** da **mesma raridade**, de qualquer edição (inclusive as que
  não saem em booster). Terreno básico não se compra. Wildcards **não** se combinam em raridades maiores.
- Fontes: 15% dos boosters, kit inicial, objetivo difícil de partida, missões.
- Onde usar: na **Coleção** (zoom da carta: "Comprar com Wildcard") e no **editor de decks** (cartas que faltam).

### Reciclagem (substitui a venda de cartas)

- **10 cartas da mesma raridade e da mesma edição → 1 carta da raridade seguinte** (comum→incomum→rara→mítica), da **mesma
  edição**, **sorteada** entre as cartas elegíveis (sem escolha do jogador). As 10 podem ser repetidas ou diferentes.
- **Mítica não recicla.** Terreno básico não entra. Cartas que estão **em algum deck** ficam bloqueadas.
- A saída é sempre normal (sem foil); foil pode ser usado como entrada.
- **Sem custo em gold.** Sorteio determinístico por seed + contador de reciclagens.
- Atalho "**Reciclar repetidas**": seleciona cópias acima de 4 de cada carta, em múltiplos de 10.
- Animação: as 10 cartas se fundem e a nova é revelada.

---

## 11. Partida rápida e dificuldade

O phase **já tem níveis de dificuldade da IA**. O modo **usa esses níveis como estão**; **não crie níveis, rating, rank, forma nem
misericórdia próprios**. O nível "médio" do phase é a referência de gold.

- **Descubra no repositório** quantos níveis de dificuldade a IA tem e como se escolhe um. Identifique qual é o **Médio** (o padrão
  do phase). Registre no plano a lista de níveis em ordem do mais fácil ao mais difícil.
- **O jogador escolhe a dificuldade a cada partida rápida** (e eu, dono do projeto, posso mudar quais níveis aparecem e o
  multiplicador de cada um editando o arquivo de configuração). A tela **não mostra "nível do inimigo" nem número nenhum**: mostra só
  o **nome da dificuldade** do phase e o bônus de gold dela (ex.: "Difícil: +10% de gold"). A última escolha fica salva
  (`lastQuickDifficulty`) e o **padrão é Média**.
- **Tabela de gold por dificuldade** (arquivo de configuração; indexada pela posição relativa à Média): `…, −2: ×0,8, −1: ×0,9,
  0 (Média): ×1,0, +1: ×1,1, +2: ×1,2, …`. Cada degrau acima soma +10 pontos percentuais; cada degrau abaixo tira 10. Nunca abaixo de
  ×0,1.

### Fluxo da tela

**escolher deck → escolher dificuldade → inimigo (com "sortear outro") → jogar**.

- **Decks:** aparecem os decks do jogador válidos no formato para o qual foram montados, com o formato no cartão.
- **Inimigo:** sorteado **no formato do deck** (Limitado: deck selado de uma edição sorteada; Expandido: deck de 60 de uma coleção;
  construídos: deck de 60 do formato). Determinístico por seed (`saveId + formato + contador de inimigos`). A dificuldade **não
  muda o deck**, só a IA que o joga.
- **Fim da partida, o que paga:** gold da vitória (270g) ou da derrota (60g), **+1200g na primeira vitória do dia**, objetivos
  (seção 12), tudo multiplicado pelo fator da dificuldade; depois espólios (seção 12), missões e histórico. **Abandonar conta como
  derrota.**
- **Treino** (opcional, fácil): partida que **não vale nada** (sem gold, missões nem histórico), contra um deck sorteado, em
  qualquer dificuldade.

### Como o deck do inimigo é gerado (selado da CPU)

No original é um servidor que monta; deve ser determinístico por `(seed, edição)`:

1. **Pool:** "abre" **6 boosters** normais da edição sorteada (valor configurável). Nunca god pack.
2. **Cores:** escolhe o **melhor par de cores** pela qualidade das cartas (ranking de draft; ou o substituto da seção 18).
3. **Composição:** **23 mágicas** (cerca de 15 criaturas, curva de mana razoável) + **17 terrenos básicos** = 40 cartas.
4. Nome gerado das cores (ex.: "Mago Azul-Preto").
5. **Limitado Expandido:** igual, mas 60 cartas e o pool vem de um grupo de edições. **Construídos:** decks de 60 cartas do formato
   (lista de arquétipos num arquivo de dados, ou gerados por regra).

---

## 12. Objetivos da partida e espólios (só partida rápida)

### Objetivos (opcionais; pagam **só se vencer**)

Cada partida sorteia **2 objetivos** (determinístico pelo save), o 1º entre fácil/médio e o 2º entre médio/difícil, **nunca da
mesma família**. A interface mostra o progresso durante a partida ("3/5", "perdido", "valendo").

| Id | Família | Nível | Condição (vencendo a partida) | Prêmio |
|---|---|---|---|---|
| fast10 / fast8 / fast6 | turnos | fácil / médio / difícil | vencer antes do turno 10 / 8 / 6 | 60g / 120g / Wildcard |
| big1 / big3 / big5 | grandes | fácil / médio / difícil | conjurar 1 / 3 / 5 mágicas com **valor de mana ≥ 5** | 60g / 120g / Wildcard |
| cast6 / cast10 | muitas | fácil / médio | conjurar 6 / 10 mágicas | 60g / 120g |
| finish10 / finish15 | vida | fácil / médio | terminar com 10 / 15 de vida ou mais | 60g / 120g |
| flawless | sem dano | difícil | vencer sem perder nenhum ponto de vida | Wildcard |

("Nível" aqui é só a dificuldade do objetivo, não tem relação com a dificuldade da IA.) Wildcard do objetivo difícil: 70% comum, 30%
incomum (se não houver como entregar, 180g). O gold dos objetivos recebe o multiplicador da dificuldade (seção 5).

### Espólios

Ao vencer, o jogador **escolhe 1 entre até 3 cartas das mais raras do deck inimigo** (mítica primeiro, depois rara...; nunca terreno
básico; desempate por seed). A carta entra na coleção (normal). Só se aplica quando o inimigo tem um deck de cartas catalogadas
(selado de edição); se o jogador sair sem escolher, a oferta fica guardada e é concedida na próxima vez.

---

## 13. Missões

3 por dia + 3 por semana. O quadro sorteia **1 missão por "vaga"** (`luta` paga gold, `deck` paga boosters, `eco` paga Wildcard; a
semanal ganha uma vaga extra de `campeonato`). O progresso conta enquanto o período dura; o prêmio é **coletado à mão** e **se
perde se o período acabar**. Missões contam **só partidas rápidas** (nunca campeonato, treino ou partida abandonada). Se não houver
edição para sortear o booster ou a Wildcard, pague 120g no lugar.

**Diárias**
- luta: "vença 2 partidas" (**180g**) · "vença 1 partida numa dificuldade **acima da Média**" (**240g**)
- deck: "vença 2 partidas com deck de 2 cores" (1 booster) · "vença 1 partida com deck de 1 cor" (1 booster)
- eco: "abra 2 boosters" (Wildcard incomum) · "compre 1 carta" (Wildcard comum) · "recicle 1 vez" (Wildcard comum)

**Semanais**
- luta: "vença 8 partidas" (**900g**) · "vença 3 partidas numa dificuldade acima da Média" (**1200g**)
- deck: "vença 3 partidas com deck de 2 cores" (2 boosters) · "vença 3 com deck de 1 cor" (2 boosters)
- eco: "abra 5 boosters" · "compre 3 cartas" · "recicle 2 vezes" (Wildcard rara cada)
- campeonato (vaga nova): "termine entre os 2 primeiros de um campeonato" (3 boosters) · "seja campeão de um campeonato Ouro ou
  do semanal" (2 boosters + 1 Wildcard rara). Esta é a única missão que conta campeonato.

---

## 14. Campeonatos

Eliminatória simples de **8 jogadores** (o jogador + 7 simulados), **3 rodadas** (quartas, semi, final). As partidas **do jogador**
são reais contra a IA; as outras mesas são **simuladas por sorteio**.

### Faixas (todos os prêmios em gold já com o corte de −40%)

| Faixa | Inscrição | Campeão | Finalista | Semifinal | Boosters extras | Frequência |
|---|---|---|---|---|---|---|
| Bronze | 200g | **1080g** | **540g** | **270g** | campeão: 1 booster | 1x por dia |
| Prata | 400g | **1920g** | **960g** | **480g** | campeão: 2 boosters | 1x por dia |
| Ouro | 800g | **3360g** | **1680g** | **840g** | campeão: 3 boosters | 1x por dia |
| **Semanal** | 1000g | **4800g** | **2400g** | **1200g** | campeão: 4 boosters; finalista: 1 booster | 1x por semana |

(Os boosters do Ouro e do Semanal substituem os collector boosters do original; são valores iniciais, ajustáveis no arquivo de
configuração.) Quem perde na 1ª rodada não ganha nada. **A inscrição não recebeu o corte de 40%** (é custo, não ganho); se ficar
caro demais na prática, eu ajusto na configuração.

### Dificuldade dos rivais (sem níveis)

Cada faixa usa uma **dificuldade da IA do phase** para o rival real do jogador (configurável): **Bronze = um degrau abaixo da
Média; Prata = Média; Ouro = um degrau acima; Semanal = um degrau acima** (ou a mais forte, se o phase tiver poucos degraus). Todo
rival real da chave joga com essa dificuldade. As mesas simuladas **não têm força**: são **50% / 50%**, sorteadas por seed.

### Regras

- A inscrição tira o gold **na hora**. Só um campeonato roda por vez. As faixas diárias são **uma vez por dia local cada** (guardar
  o último dia de cada faixa); o semanal é **uma vez por semana ISO** (segunda 00:00 → domingo 23:59, hora do aparelho).
- Nas faixas diárias o jogador **escolhe o formato** ao se inscrever e precisa ter um deck válido nele. No **semanal o formato é
  sorteado pela semana** (igual para todos os saves): lista `limitado, expandido, standard, pioneer, modern, pauper, brawl` (só os
  implementados). As semanas andam em **ciclos** do tamanho da lista: em cada ciclo cada formato aparece uma vez, em ordem
  sorteada pelo número do ciclo; **nunca o mesmo formato duas semanas seguidas** (se o 1º do ciclo novo for igual ao último do
  anterior, troque o 1º com o 2º). Só se inscreve com um deck válido no formato da semana. A tela mostra o formato e quanto falta
  para trocar.
- **Chave:** sorteia-se a ordem dos 8 jogadores (o jogador + 7 com nomes gerados) e formam-se os pares, tudo por seed (save +
  número do campeonato).
- **Rodada do jogador:** o rival joga um deck gerado por seed `(save, campeonato, rodada)` no formato do campeonato. Vitória →
  próxima rodada (as outras mesas são simuladas). **Derrota → eliminado**; o resto é simulado até o campeão, e a colocação é a
  rodada em que caiu (quartas, semi ou final).
- **Abandonar elimina.**
- As partidas de campeonato **não pagam gold próprio nem bônus do dia, não contam como partida rápida para missões**: o pagamento é
  o prêmio. Contam no histórico (marcadas como campeonato).
- O estado (chave, resultados, rodada) fica no save e **sobrevive a fechar o app**. A inscrição é paga uma vez; não dá para "refazer".
- Tela: chave, rodada atual, resultados das outras mesas e, no fim, a colocação e os prêmios (gold + boosters fechados no inventário).

---

## 15. Partida em andamento e abandono

- Ao iniciar uma partida (rápida ou de campeonato), grave no save uma **partida em andamento** (tipo, dificuldade, seed, id)
  **antes** de começar. Ao terminar, o resultado é aplicado e a marca some.
- Se o jogador **fechar o app / perder conexão** e não puder retomar, ao reabrir a partida em andamento conta como **derrota** (60g
  na rápida, com o multiplicador; em campeonato, eliminação). O app espera até **3 horas** pela retomada.
- **Desistir** conta como derrota. Nunca contar a mesma partida duas vezes (chave por id da partida).
- Uma partida que nem chegou a iniciar (o motor recusou) não conta.

---

## 16. Histórico e estatísticas

Histórico das últimas **200** partidas (data, resultado, deck, formato, cores/edição do inimigo, dificuldade, se foi campeonato, gold
ganho). Tela de estatísticas (só do histórico e do inventário): partidas, vitórias, taxa, sequência atual e melhor, taxa por deck e
por cor do inimigo, gold total, cartas mais usadas em decks vencedores, boosters abertos, raras/míticas abertas, cartas por edição.
**Sem rank, rating ou nível.**

---

## 17. Telas e navegação (sem mapa)

Cabeçalho próprio dentro da campanha: à esquerda **Início · Decks · Loja · Coleção**; à direita: as 4 Wildcards, o gold, os
boosters fechados (clicar abre a estante), Estatísticas, Configurações e sair da campanha.

| Tela | O que tem |
|---|---|
| **Campanhas** | lista de saves; criar (escolher edição inicial + abrir o kit), exportar, importar, apagar |
| **Início** | destaques (campeonato semanal com o formato da semana; lista de desejos com cartas ao alcance das Wildcards), boosters fechados, **missões** (medalhões com progresso; um clique coleta) e o botão **Jogar** |
| **Jogar** (menu) | **Partida rápida**, **Campeonato**, **Treino** |
| **Partida rápida** | deck → dificuldade (com o bônus de gold) → inimigo (com "sortear outro") → jogar |
| **Campeonato** | faixas, formato, preços/prêmios, inscrição, chave e rodadas |
| **Decks** + editor | lista, rascunho, formato, sideboard, sugerir terrenos, escolha de impressão |
| **Loja** | boosters (1, 10, aleatório, 10 aleatórios) e loja do dia |
| **Coleção** | abas **Cartas** (por edição / inventário / lista de desejos) e **Reciclar** |
| **Abertura de boosters** | fluxo da seção 7 |
| **Estatísticas**, **Missões**, **Configurações** (efeitos, som, reduzir movimento) | |

Depois de cada partida volta-se à tela de onde saiu, mostrando: resultado, gold ganho (detalhe: base, primeira vitória, objetivos,
multiplicador da dificuldade), objetivos cumpridos, escolha de espólio e aviso de **edição completa**.

---

## 18. Peças que dependem do motor (adaptações)

O original usa o **Forge** como motor e um servidor próprio. No `magic` isso muda. Descubra o que o phase já tem e decida cada
item, registrando no plano:

| Peça do original | O que fazer no `magic` |
|---|---|
| Montar deck selado da CPU | usar o construtor de deck da IA do phase se existir; senão o algoritmo da seção 11 |
| Qualidade de cartas (para escolher as cores do deck da CPU) | dados de ranking de draft se houver; senão nota própria (raridade, custo de mana, poder/resistência, palavras-chave) |
| Dificuldade da IA | **usar os níveis que o phase já tem** (nenhum nível novo) |
| Modelos de booster por edição e god pack | dados de booster disponíveis (ex.: Scryfall/MTGJSON); se faltarem, o modelo padrão da seção 7 |
| Lista de cartas elegíveis por edição | dados do catálogo (seção 6); documentar o critério |
| Legalidade por formato | dados de legalidade por carta (Scryfall); começar só com Limitado/Expandido |
| Estatísticas da partida (turnos, vida perdida, mágicas, mágicas com valor de mana ≥ 5) | ouvir os eventos do motor durante a partida |
| Imagens das cartas | Scryfall (respeitando limite de pedidos e sem alterar a imagem), cache local (IndexedDB, ~7 dias) e funcionamento sem rede mostrando só texto |

---

## 19. Plano de entrega em fases

Cada fase termina com testes passando, o app abrindo e commit.

1. **Fundação:** arquivo único de configuração (todos os números deste documento), gerador de números aleatórios com seed, tipos do
   save, persistência + migrações + exportar/importar, tela de campanhas (criar/listar/apagar).
2. **Cartas e boosters:** catálogo de edições/cartas elegíveis, geração determinística de boosters (normal, god pack, Wildcard), kit
   inicial, inventário, fluxo de abertura (animação simples).
3. **Coleção e decks:** tela da Coleção com progresso e filtros; editor de decks (Limitado primeiro), sideboard, sugerir terrenos,
   regras de cópias.
4. **Loja e economia:** gold, loja de boosters, loja do dia, Wildcards, reciclagem, bônus de edição completa.
5. **Partida rápida:** escolha de dificuldade com o multiplicador de gold, geração do inimigo, integração com o motor, fim de
   partida (gold, primeira vitória do dia), partida em andamento/abandono, histórico.
6. **Extras de partida:** objetivos e espólios.
7. **Campeonatos:** faixas diárias, chave, simulação, rodadas reais, prêmios; depois o semanal com formato por semana.
8. **Missões, estatísticas, treino**, Limitado Expandido e demais formatos (conforme o motor permitir), polimento de animações e
   sons.

### Testes que quero ver (funções puras)

- Seeds: mesma entrada = mesmo booster / loja / inimigo / chave; recarregar não muda nada.
- Economia: 270g de vitória na Média, 60g de derrota, +1200g só na primeira vitória do dia, multiplicador por degrau (−10% / +10%),
  arredondamento, mínimo ×0,1, preços de loja **inalterados**.
- Boosters: composição por raridade, ausência de variantes, god pack (1/100, garantia nos 300), Wildcard 15% e raridades.
- Coleção: cartas elegíveis incluem as que não saem em booster; edição completa paga uma vez; sem "perfeita".
- Reciclagem: 10→1, mesma edição/raridade, mítica bloqueada, cartas em deck bloqueadas, saída entre as elegíveis.
- Campeonato: 8 jogadores, 3 rodadas, derrota elimina e simula o resto, prêmios por colocação, uma vez por dia/semana, formato
  semanal nunca repete na semana seguinte, abandono elimina.
- Deck: 4 cópias, exceções, sideboard 15, regras de Limitado (40 cartas, mesma edição).
- Migração de save e validação na importação.

### Critérios de aceite

- Dá para criar uma campanha, abrir o kit, montar um deck só com as cartas abertas, jogar uma partida rápida contra a CPU em
  qualquer dificuldade do phase, ver gold e coleção crescerem, comprar boosters/cartas e jogar um campeonato completo, **tudo sem
  mapa**.
- Recarregar a página no meio de qualquer etapa (booster, partida, campeonato) não repete nem re-sorteia nada.
- Todos os números ajustáveis estão no arquivo de configuração.
- Nenhuma menção a mapa, região, chefe, relíquia, run, collector booster, calor, variante, nível, rating ou rank na interface.

---

## 20. Como me reportar o andamento

No fim de cada fase, me diga em linguagem simples: o que ficou pronto, como testar na tela (passo a passo), o que ficou de fora e
por quê, e qual é a próxima fase. Se encontrar algo no phase que torne uma regra deste documento impossível ou muito cara,
**avise e proponha uma alternativa** em vez de seguir em silêncio.

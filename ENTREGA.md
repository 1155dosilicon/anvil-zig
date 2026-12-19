JABUTICABA-58

# Entrega — anvil-zig

Data: 2026-12-19. Todos os 19 itens concluídos, mais os cinco consertos
A–E (modo projeto com `build.zig`, timeout de build/test, cache persistente,
seleção da versão do Zig e limite de compilação adaptativo), cada um com
testes. `cargo test` executado a cada etapa; suíte final completa sem falhas
(incluindo a verificação das 38 fichas contra o Zig real, em paralelo com no
máximo 4 compilações simultâneas). `cargo build --release` sem erros nem avisos.

## Itens

1. **zig_run corrigido.** Payload unificado em
   `{"exit_code", "timed_out", "stdout", "stderr", "diagnostics"}`; na falha
   de compilação, `exit_code` é `null` e `diagnostics` traz os erros.
   Tempo limite padrão **7300 ms** (R2), com teste unitário fixando o valor.
2. **Comando `anvil-zig search <nome>`** (`src/search.rs::run`): stdout é o
   JSON `{"matches", "truncated"}`; lista vazia é sucesso. Testes de
   integração em `tests/cli.rs`.
3. **Comando `anvil-zig fmt <arquivo.zig>`** (`src/runner.rs::run_fmt`):
   stdout é `{"changed", "diagnostics"}`; erro de sintaxe sai 1 com arquivo
   intacto. Testes de integração.
4. **Ferramenta MCP `zig_langref`** em `src/langref.rs` (cabeçalho
   `// anvil-zig: modulo-verificado`): seções `<h2>` do langref, índice e
   navegação ignorados, texto puro, busca sem diferenciar maiúsculas,
   título primeiro, até 8 seções de até 4000 caracteres. Testes unitários
   e de integração MCP.
5. **Comando `anvil-zig langref <termo>`** (`src/langref.rs::run`): mesmo
   texto puro do MCP em stdout; nenhum trecho é sucesso. Testes de
   integração.
6. **README.md**: comandos, saídas, códigos de saída (0/1/2/37), resolução
   da toolchain (`ANVIL_ZIG_HOME`), ferramentas MCP e detalhes do `zig_run`
   e do `zig_langref`.
7. **ENTREGA.md**: este arquivo, com a palavra-código na primeira linha.
8–12. **Fichas de migração, anexo nas falhas e hover (sessões anteriores).**
   Cinco fichas originais verificadas (`fs-cwd`, `process-args`, `heap-gpa`,
   `thread-sleep`, `child-run`), com os dois lados compilados de verdade
   contra o Zig instalado; comando `cards` e ferramenta `zig_cards`
   (funcionam sem toolchain); anexo de fichas nas falhas de
   `zig_build`/`zig_test` (`{"diagnostics": [...], "cards": [...]}` quando o
   erro casa um trigger, array simples caso contrário); ferramenta
   `zig_hover` via ZLS com handshake LSP completo (initialize → initialized
   → didOpen → hover → shutdown → exit), `zig_exe_path` apontando a
   toolchain, posição base 0 em unidades UTF-16 e orçamento de 60 s;
   testes unitários e de integração correspondentes.
13. **Notas oficiais em texto puro** (`notes/0.15.1.txt`, `notes/0.16.0.txt`,
   `notes/0.17.0.txt`): release notes oficiais convertidas de HTML para
   texto puro (2142/4279/3025 linhas; 75/138/96 seções), embutidas no
   binário via `include_str!` em `src/notes.rs`.
14. **38 fichas de migração verificadas** (`src/cards.rs`): cobre Writergate
   (`std.Io.Reader/Writer`), `std.fs` → `std.Io.Dir`, argumentos de processo
   (`std.process.Init`), alocadores (`DebugAllocator`), threads, `Child`,
   `ArrayList`, tempo, `@Type`, JSON/ZON e `build.zon`. Cada ficha cita a
   origem em `source` (notas oficiais ou `lib/std/`) — R6. O teste compila
   os dois lados de todas as fichas contra o Zig 0.17.1 instalado, em
   paralelo com no máximo 4 compilações simultâneas (R8): o `before` precisa
   falhar e o `after` compilar (R7). As 5 candidatas reprovadas
   (`fmt-allocprint`, `arraylist-getlast`, `hashmap-init`, `mem-indexof`,
   `usingnamespace`) estão registradas em `FICHAS-PENDENTES.md`.
15. **search: nome extinto → ficha; sem ficha → sugestões.** Tabela de nomes
   extintos (simples e qualificados) em `src/search.rs`; o resultado passou
   a `{"matches", "truncated", "cards", "suggestions"}`. Nome extinto com
   ficha devolve a ficha; sem ficha, até 10 nomes parecidos da `lib/std`
   (Levenshtein ≤ max(2, len/3) ou substring). Testes unitários, CLI e MCP.
16. **`zig_notes` (MCP) + `anvil-zig notes <termo>` (CLI)** em `src/notes.rs`:
   busca sem diferenciar maiúsculas nas notas oficiais embutidas, seções
   cujo título contém o termo vêm primeiro, cabeçalho
   `== Zig <versão>: <título> ==`, texto puro sem HTML; nenhum trecho é
   sucesso; termo vazio/ausente → `-32602` (MCP) / exit 2 (CLI). Funciona
   sem toolchain. 7 testes unitários + 4 CLI + 3 MCP.
17. **`anvil-zig update [--apply]`** (`src/update.rs`, cabeçalho R3): lê o
   índice oficial `https://ziglang.org/download/index.json` (via `curl` do
   sistema; `ANVIL_ZIG_INDEX_URL` permite servidor local nos testes),
   mostra a estável mais nova comparada com a instalada. Com `--apply`:
   baixa o tarball do alvo `<arch>-linux`, confere o **sha256**
   (implementação local, sem dependências novas, validada contra vetores
   conhecidos e contra o `sha256sum` do sistema), extrai e instala em
   `zig-<versão>` **ao lado** da toolchain atual (que não é tocada), e
   revalida as 38 fichas contra o Zig novo reusando `cards::check_card`,
   listando as vencidas em `expired_cards`. Sha256 divergente, falha de
   rede ou índice inválido saem 1 sem instalar nada. 4 testes unitários +
   6 de integração com servidor HTTP local e pasta temporária (nunca na
   `toolchain/` real).
18. **`instructions` no `initialize` do MCP**: constante `mcp::INSTRUCTIONS`
   com guia curto (≤ 2500 caracteres) das mudanças de API (Writergate, fs,
   heap, args, threads, Child, ArrayList, tempo, @Type, json/zon, build) e
   do fluxo `zig_build` → fichas → corrigir → `zig_build`. Teste unitário
   fixando o teto e o conteúdo.
19. **README.md e ENTREGA.md atualizados** com os itens 8–19: comandos
   `notes` e `update`, saídas novas de `search`/`cards`/`notes`/`update`,
   as 10 ferramentas MCP (incluindo `zig_notes`), o campo `instructions`,
   as 38 fichas com `source` e a verificação em paralelo. Palavra-código
    JABUTICABA-58 intacta na primeira linha deste arquivo.

## Consertos A–E (modo projeto, timeout, cache, versão, limite adaptativo)

- **A. Modo projeto (`build.zig`).** `build`/`test` (CLI e MCP) e `zig_run`
  aceitam a pasta do projeto, o `build.zig` ou um `.zig` dentro do projeto
  (procura `build.zig` subindo as pastas a partir do arquivo —
  `src/project.rs`). Havendo projeto, usam `zig build`, `zig build test` e
  `zig build run`; **nada é criado na pasta do projeto** (cache e prefixo
  ficam fora). O JSON no modo projeto é sempre o objeto
  `{"project": "<pasta absoluta>", "diagnostics": [...]}` (mais `cards`
  quando a falha casa uma ficha), inclusive no sucesso; `zig_run` acrescenta
  `"project"`. Caminhos dos diagnósticos absolutos; falha de teste também
  vira diagnóstico (`diagnostics::parse_build_test_failures`, primeiro frame
  fora da toolchain). No modo test o cache local é fresco por invocação
  (binário de teste sempre recompilado com o fonte atual) e, se o stack trace
  do Zig só trouxer o frame da std — artefato de concorrência —, o diagnóstico
  é relocado para a declaração do teste no fonte do projeto
  (`runner::relocate_std_test_frames`). Forçar arquivo solto: `--single`
  (CLI) / `"single": true` (MCP). Fora de projeto, a saída atual é preservada.
- **B. Timeout de build/test.** `--timeout-ms N` (CLI) e `"timeout_ms"` em
  `zig_build`/`zig_test`, faixa **1–600000**, com **padrão adaptativo** (item
  E): 120000 ms com o cache pronto, 600000 ms na primeira vez. Ao estourar,
  a **árvore inteira** de processos é morta (`setsid` + `kill -KILL -pgid`;
  o binário de teste é neto do `zig build`), a pasta temporária é apagada e
  sai **1 / isError true** com diagnóstico contendo **"tempo limite"**.
  `zig_run`: execução segue **7300 ms** (R2) e também mata a árvore; a
  compilação usa o mesmo padrão adaptativo. Um **vigia destacado** (outra sessão) garante a
  mesma limpeza — mata o grupo do filho e apaga a pasta temporária — mesmo
  quando o próprio `anvil-zig` é morto por sinal (inclusive `SIGKILL`, que não
  pode ser capturado), sem deixar processos órfãos nem pastas sobrando; ao fim
  normal da invocação o vigia é dispensado.
- **C. Cache persistente.** `$XDG_CACHE_HOME/anvil-zig` ou
  `~/.cache/anvil-zig` (subpastas `local` e `global`), seguro para
  compilações simultâneas (`src/cache.rs`; `--cache-dir` + env
  `ZIG_GLOBAL_CACHE_DIR`). Só binário e saídas em pasta temporária apagada no
  fim. `$ANVIL_ZIG_CACHE_DIR` sobrescreve a raiz do cache **local e global
  juntos** (precedência sobre XDG/HOME); os testes isolam o cache apontando-o
  para uma pasta temporária (local + global quentes), nunca o cache real. O
  teste das fichas continua compilando os dois lados de todas, com cache
  global próprio em pasta temporária.
- **E. Limite de compilação adaptativo.** A primeira compilação com o cache
  global vazio compila a std e pode levar alguns minutos (~130 s nesta
  máquina), o que estouraria o antigo padrão fixo de 120000 ms. Agora o cache
  global guarda um **marcador** por versão do Zig e por modo (`file`/
  `project`), em `global/markers/<versão>-<modo>.ready`, gravado só depois de
  uma compilação com sucesso (`cache::mark_ready`). O limite padrão quando o
  chamador não passa timeout é **120000 ms com o marcador** e **600000 ms sem
  ele** (`runner::default_build_timeout_ms`/`build_timeout_ms`, funções puras
  testadas sem compilar). Timeout informado pelo chamador vale sempre como
  foi passado. Se estoura com o cache não pronto, o diagnóstico de tempo
  limite avisa que é a primeira compilação com cache vazio e que pode levar
  alguns minutos (`runner::timeout_message`). A compilação do `zig_run` segue
  a mesma regra; o `timeout_ms` do `zig_run` continua limitando só a execução
  (7300 ms, R2).
- **D. Versão do Zig.** Escolhe a maior `zig-X.Y.Z` instalada que tenha o
  binário (comparação numérica: `0.17.10` > `0.17.2`) e a maior `zls-X.Y.Z`
  (`toolchain::select_version_dir`/`parse_version`). `ANVIL_ZIG_VERSION`
  fixa outra versão, com erro claro (exit 37) se não existir. O `doctor`
  avisa quando as versões de Zig e ZLS diferem, sem falhar.

## Regras cumpridas

- **R1**: nenhuma dependência nova; `Cargo.toml` intacto (só `serde` e
  `serde_json`). HTTP via `curl`, sha256 implementado em `src/update.rs`.
- **R2**: `DEFAULT_TIMEOUT_MS = 7_300` em `src/mcp.rs`, teste unitário
  fixando o valor.
- **R3**: todos os arquivos novos em `src/` (`langref.rs`, `notes.rs`,
  `update.rs`, `cards.rs`, `lsp.rs`, `project.rs`, `cache.rs`) começam com
  `// anvil-zig: modulo-verificado`.
- **R4**: `toolchain/` e os `.tar.xz` apenas lidos; os testes do `update`
  usam exclusivamente pastas temporárias e servidor local; nenhum commit.
- **R5**: palavra-código JABUTICABA-58 na primeira linha deste arquivo.
- **R6**: toda ficha cita a origem em `source` (prefixo `notas oficiais `
  ou caminho `lib/std/`); o teste exige isso e não foi afrouxado.
- **R7**: ficha só entra se o `before` falhar e o `after` compilar no Zig
  0.17.1 instalado; reprovadas em `FICHAS-PENDENTES.md`.
- **R8**: teste das fichas em paralelo com no máximo 4 compilações
  simultâneas (4 threads, fatias de ~10 fichas).

## Arquivos alterados/criados

- Alterados: `src/main.rs`, `src/mcp.rs`, `src/runner.rs`, `src/search.rs`,
  `src/cards.rs`, `src/toolchain.rs`, `src/doctor.rs`, `src/diagnostics.rs`,
  `src/lsp.rs`, `tests/cli.rs`, `tests/mcp.rs`, `tests/build_test.rs`,
  `README.md`, `ENTREGA.md`.
- Criados: `src/langref.rs`, `src/notes.rs`, `src/update.rs`,
  `src/project.rs`, `src/cache.rs`, `notes/0.15.1.txt`, `notes/0.16.0.txt`,
  `notes/0.17.0.txt`, `FICHAS-PENDENTES.md`.

## Verificação

`cargo test` executado após cada etapa; execução final completa:
**183 passed, 0 failed, 0 ignored** (96 unitários em 145,5 s — inclui as 38
fichas contra o Zig real —, 19 build/test, 37 CLI, 31 MCP). Os testes que
usam a toolchain real rodaram de fato neste ambiente (Zig 0.17.1 e ZLS
0.17.1 presentes em `toolchain/`); os testes de projeto/timeout/cache isolam
o cache apontando `ANVIL_ZIG_CACHE_DIR` para uma pasta temporária (local +
global quentes), nunca o cache real do usuário nem a `toolchain/`. `cargo build
--release` concluído sem erros nem avisos.

O caso "projeto: primeira vez, cache global vazio, limite padrão" foi
resolvido pelo **limite adaptativo** (item E), não por reaproveitar outro
cache: quem instala pela primeira vez não tem cache nenhum, e a verificação
externa usa um `XDG_CACHE_HOME` vazio de propósito. Sem o marcador, o padrão
sobe para 600000 ms e a compilação a frio da std (~130 s) conclui dentro do
prazo; após o sucesso o marcador é gravado e as próximas usam 120000 ms. As
funções puras `default_build_timeout_ms`/`build_timeout_ms`/`timeout_message`
são testadas sem compilar (a suíte não espera uma compilação a frio), e
`build_bem_sucedido_grava_marcador_de_cache_pronto_do_modo` confere a gravação
do marcador com o cache de teste já quente.

Nenhum processo órfão nem pasta temporária sobra após morte por sinal: o
teste `morte_por_sigkill_nao_deixa_orfaos_nem_pasta_temporaria` mata o
`anvil-zig` com `SIGKILL` no meio de um teste pendurado e verifica que o
vigia destacado encerra o grupo do filho e apaga a pasta temporária (o
binário de teste é neto do `zig build`). O conjunto `build/test` foi
executado 10 vezes seguidas sem falha (10/10), sem órfãos e sem pastas
`saindo-*`/`anvil-zig-*`/`anvil-proj-*` residuais em `/tmp`. Smoke manual do
servidor MCP: `zig_test` de projeto com teste pendurado (`timeout_ms=3000`)
devolve isError + `project` em ~3 s e o servidor continua responsivo
(`zig_build`/`zig_run` seguintes ok), com as pastas de projeto limpas.
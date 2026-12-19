JABUTICABA-58

# Entrega — anvil-zig

Data: 2026-12-19. Todos os 19 itens concluídos, com `cargo test` executado
a cada item. Suíte final: **141 testes passando, 0 falhas**
(76 unitários + 8 build/test + 33 CLI + 24 MCP), incluindo a verificação
das 38 fichas contra o Zig 0.17.1 real (168,7 s, em paralelo com no máximo
4 compilações simultâneas). `cargo build --release` sem erros nem avisos.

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

## Regras cumpridas

- **R1**: nenhuma dependência nova; `Cargo.toml` intacto (só `serde` e
  `serde_json`). HTTP via `curl`, sha256 implementado em `src/update.rs`.
- **R2**: `DEFAULT_TIMEOUT_MS = 7_300` em `src/mcp.rs`, teste unitário
  fixando o valor.
- **R3**: todos os arquivos novos em `src/` (`langref.rs`, `notes.rs`,
  `update.rs`, `cards.rs`, `lsp.rs`) começam com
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
  `src/lsp.rs`, `tests/cli.rs`, `tests/mcp.rs`, `README.md`, `ENTREGA.md`.
- Criados: `src/langref.rs`, `src/notes.rs`, `src/update.rs`,
  `notes/0.15.1.txt`, `notes/0.16.0.txt`, `notes/0.17.0.txt`,
  `FICHAS-PENDENTES.md`.

## Verificação

`cargo test` executado após cada item; execução final: **141 passed,
0 failed, 0 ignored** (76 unitários em 168,7 s — inclui as 38 fichas contra
o Zig real —, 8 build/test, 33 CLI, 24 MCP). Os testes que usam a toolchain
real rodaram de fato neste ambiente (Zig 0.17.1 e ZLS 0.17.1 presentes em
`toolchain/`). `cargo build --release` concluído sem erros.
# anvil-zig

Ferramenta de apoio ao desenvolvimento [Zig](https://ziglang.org) em Linux:
compila, testa, formata, executa, consulta a biblioteca padrão, a
referência da linguagem e as notas de versão oficiais, mostra fichas de
migração "antes -> agora" das APIs que mudaram no Zig 0.17.1, sugere
substitutos para nomes extintos, verifica atualizações do Zig e faz hover
via ZLS — pela linha de comando ou como servidor MCP.

- Linguagem: Rust (edition 2021). Dependências: apenas `serde` e `serde_json`.
- Toolchain: Zig 0.17.1 e ZLS 0.17.1, resolvidas em `toolchain/` (veja abaixo).
- Somente Linux.

## Compilar e testar

```sh
cargo build --release   # binário em target/release/anvil-zig
cargo test              # testes unitários e de integração
```

Os testes de integração que dependem da toolchain real são pulados
automaticamente quando ela não está instalada.

## Toolchain

A toolchain é procurada em:

1. `$ANVIL_ZIG_HOME`, se definida;
2. caso contrário, `<diretório atual>/toolchain`.

Estrutura esperada:

```
toolchain/
  zig-0.17.1/zig    # binário do Zig (com lib/std e doc/langref.html ao lado)
  zls-0.17.1/zls    # binário do ZLS
```

Se algum binário estiver ausente, o programa sai com o código **37** e
reporta os caminhos faltantes em stderr.

## Comandos

```
anvil-zig <comando>
```

| Comando | Descrição |
|---|---|
| `doctor` | Verifica a toolchain e mostra versão e caminho do Zig e do ZLS. |
| `build <arquivo.zig>` | Compila o arquivo (`zig build-exe`) e mostra os erros como JSON. |
| `test <arquivo.zig>` | Roda os testes do arquivo (`zig test`) e mostra os erros como JSON. |
| `search <nome>` | Procura declarações `pub` pelo nome exato na biblioteca padrão (`lib/std`). Nome extinto devolve a ficha de migração correspondente; sem ficha, sugere nomes parecidos. |
| `fmt <arquivo.zig>` | Formata o arquivo no lugar com `zig fmt`. |
| `langref <termo>` | Procura um termo na referência da linguagem (`doc/langref.html`) e mostra os trechos em texto puro. |
| `cards` | Lista as fichas de migração "antes -> agora" do Zig 0.17.1 como JSON (não precisa da toolchain). |
| `notes <termo>` | Procura um termo nas notas de versão oficiais (0.15.1, 0.16.0 e 0.17.0), embutidas em texto puro (não precisa da toolchain). |
| `update [--apply]` | Compara a versão instalada com a estável mais nova do índice oficial do Zig; `--apply` baixa, confere o sha256, instala ao lado da atual e lista as fichas vencidas. |
| `mcp` | Servidor MCP por stdio (JSON-RPC 2.0). |

Caches e binários temporários vão para diretórios temporários: nenhum
artefato é deixado ao lado dos fontes.

### Saídas e códigos de saída

- `build` / `test`: stdout é um array JSON de diagnósticos
  (`[{"file", "line", "column", "message"}]`), vazio em caso de sucesso.
  O progresso do Zig vai para stderr.
- `search`: stdout é `{"matches": [{"file", "line", "signature", "doc"}],
  "truncated", "cards", "suggestions"}` — até 50 ocorrências; `doc` é o
  comentário `///` acima da declaração ou `null`. Quando o nome é uma API
  extinta com ficha de migração, `cards` traz a ficha; sem ficha,
  `suggestions` traz até 10 nomes parecidos da `lib/std` (distância de
  edição ou substring). Lista vazia também é sucesso (exit 0).
- `fmt`: stdout é `{"changed", "diagnostics"}`. Erro de sintaxe sai com
  código 1, mantém o arquivo intacto e traz diagnósticos localizados.
- `langref`: stdout é texto puro com os trechos das seções que contêm o
  termo (busca sem diferenciar maiúsculas; seções cujo título contém o
  termo vêm primeiro). Até 8 seções, de até 4000 caracteres cada, com
  marcador `[resultado truncado]` quando há corte. Nenhum trecho também
  é sucesso.
- `cards`: stdout é um array JSON de fichas
  (`[{"id", "before", "after", "explanation", "source"}]`): `before` é o
  trecho antigo que não compila mais, `after` o equivalente que compila no
  Zig 0.17.1 e `source` a origem (notas oficiais ou arquivo da `lib/std`).
  São **38 fichas verificadas**, cobrindo Writergate (`std.Io`),
  `std.fs` → `std.Io.Dir`, argumentos de processo, alocadores, threads,
  `Child`, `ArrayList`, tempo, `@Type`, JSON/ZON e `build.zon`. Os dois
  lados de cada ficha são verificados contra o Zig instalado pelos testes
  (o `before` precisa falhar e o `after` compilar); as reprovadas ficam
  registradas em `FICHAS-PENDENTES.md`.
- `notes`: stdout é texto puro com os trechos das seções das notas oficiais
  que contêm o termo, no formato `== Zig <versão>: <título> ==` (busca sem
  diferenciar maiúsculas; título primeiro). Nenhum trecho também é sucesso.
- `update`: stdout é JSON `{"current", "latest", "update_available",
  "target"}`; com `--apply` bem-sucedido acrescenta `{"applied": true,
  "installed", "sha256", "expired_cards", "check_errors"}`. O sha256 do
  tarball é conferido antes de instalar; a versão nova vai para
  `zig-<versão>` ao lado da atual, que não é tocada. `expired_cards` lista
  as fichas que deixaram de se sustentar no Zig novo. Falha de rede,
  índice inválido ou sha256 divergente saem com código 1.

Códigos de saída:

| Código | Significado |
|---|---|
| 0 | Sucesso. |
| 1 | Falha de compilação/teste/formatação, erro de I/O ou falha do `update` (rede, índice, sha256). |
| 2 | Uso incorreto (argumentos faltando/sobrando, arquivo inexistente, comando desconhecido). |
| 37 | Toolchain não encontrada. |

## Servidor MCP

```sh
anvil-zig mcp
```

JSON-RPC 2.0 por stdio, uma mensagem por linha; stdout é reservado ao
protocolo. Suporta `initialize` (versão `2024-11-05`), `ping`, `tools/list`
e `tools/call`. O `initialize` devolve um campo `instructions` com um guia
curto (≤ 2500 caracteres) das mudanças de API e do fluxo de migração
(`zig_build` → fichas → corrigir → `zig_build`). O stdin fechado (EOF)
encerra o servidor. Erros de ferramenta viram `isError: true` no resultado;
o servidor continua rodando.

Exemplo de configuração em um cliente MCP:

```json
{
  "mcpServers": {
    "anvil-zig": {
      "command": "/caminho/para/anvil-zig",
      "args": ["mcp"],
      "env": { "ANVIL_ZIG_HOME": "/caminho/para/toolchain" }
    }
  }
}
```

### Ferramentas

| Ferramenta | Parâmetros | Resultado |
|---|---|---|
| `zig_doctor` | — | Relatório da toolchain (versões e caminhos). |
| `zig_build` | `file` | Diagnósticos de compilação como JSON; com fichas de migração em `cards` quando a falha casa uma API que mudou. |
| `zig_test` | `file` | Diagnósticos de compilação e falhas de teste como JSON; com fichas de migração em `cards` quando a falha casa uma API que mudou. |
| `zig_fmt` | `file` | `{"changed", "diagnostics"}`; formata no lugar. |
| `zig_run` | `file`, `timeout_ms` (opcional) | `{"exit_code", "timed_out", "stdout", "stderr", "diagnostics"}`. |
| `zig_search` | `name` | `{"matches", "truncated", "cards", "suggestions"}` com declarações `pub` da `lib/std`; nome extinto traz a ficha, sem ficha traz sugestões. |
| `zig_langref` | `term` | Trechos da referência da linguagem em texto puro (título, âncora e corpo). |
| `zig_cards` | — | Array JSON com as 38 fichas de migração "antes -> agora" (`id`, `before`, `after`, `explanation`, `source`). |
| `zig_notes` | `term` | Trechos das notas de versão oficiais (0.15.1 a 0.17.0) em texto puro, com a versão em cada cabeçalho. |
| `zig_hover` | `file`, `line`, `column` | Texto do hover do ZLS (assinatura e documentação) na posição. |

Detalhes do `zig_run`:

- Compila e executa o arquivo, capturando stdout/stderr.
- `timeout_ms` vale para a **execução do programa**, não para a compilação.
  Padrão: **7300 ms**; intervalo aceito: 1 a 300000 ms.
- Ao estourar o prazo, o processo é morto e `timed_out` é `true`.
- Se a compilação falhar, `exit_code` é `null` e `diagnostics` traz os
  erros de compilação.
- `isError` marca erro de compilação, `exit_code != 0` ou tempo limite.

Detalhes do `zig_langref`:

- Busca textual, sem diferenciar maiúsculas, nas seções do
  `doc/langref.html` da toolchain (o índice e a navegação são ignorados).
- Seções cujo título contém o termo vêm primeiro; depois as que o contêm
  no corpo, em ordem de documento.
- Até 8 seções, de até 4000 caracteres cada (janela ao redor da primeira
  ocorrência); nenhum trecho não é erro.

Detalhes das fichas de migração (`zig_cards`, `cards` e o anexo em
`zig_build`/`zig_test`):

- Cada ficha traz `id`, `before` (trecho antigo que falha), `after`
  (trecho novo que compila), `explanation` curta e `source` (origem: notas
  oficiais ou arquivo da `lib/std`). Os dois lados são compilados de
  verdade nos testes com o Zig instalado: o `before` precisa falhar e o
  `after` compilar; ficha reprovada vai para `FICHAS-PENDENTES.md`.
- São 38 fichas verificadas; os testes compilam os dois lados de todas em
  paralelo (no máximo 4 compilações simultâneas).
- Quando `zig_build` ou `zig_test` falha com um erro que casa uma ficha
  (ex.: `struct 'fs' has no member named 'cwd'`), o JSON passa a ser
  `{"diagnostics": [...], "cards": [...]}`; sem ficha correspondente,
  continua o array simples de diagnósticos.
- `zig_cards`, `anvil-zig cards`, `zig_notes` e `anvil-zig notes` são
  dados estáticos: funcionam mesmo sem a toolchain.

Detalhes do `zig_hover`:

- Abre o ZLS instalado (`toolchain/zls-0.17.1/zls`) por stdio e faz o
  handshake LSP completo (initialize → initialized → didOpen → hover →
  shutdown → exit), apontando o Zig da toolchain via `zig_exe_path`.
- `line` e `column` são base 0; a coluna é em unidades UTF-16, como no LSP.
- Devolve o texto do hover (assinatura + comentário `///`); posição sem
  símbolo devolve "Sem hover para esta posição.". Orçamento total da
  sessão: 60 segundos.

## Licença

MIT.
# anvil-zig

Ferramenta de apoio ao desenvolvimento [Zig](https://ziglang.org) em Linux:
compila, testa, formata, executa, varre código antigo sem compilar, consulta
a biblioteca padrão, lista membros de tipos/namespaces da `std` via ZLS,
consulta a referência da linguagem e as notas de versão oficiais, mostra
fichas de migração "antes -> agora" das APIs que mudaram no Zig 0.17.1,
sugere substitutos para nomes extintos, verifica atualizações do Zig e faz
hover via ZLS — pela linha de comando ou como servidor MCP.

- Linguagem: Rust (edition 2021). Dependências: apenas `serde` e `serde_json`.
- Toolchain: Zig e ZLS resolvidos em `toolchain/` — por padrão a maior versão
  `zig-X.Y.Z`/`zls-X.Y.Z` instalada que tenha o binário (veja abaixo).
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

Estrutura esperada (pode haver várias versões ao lado):

```
toolchain/
  zig-0.17.1/zig    # binário do Zig (com lib/std e doc/langref.html ao lado)
  zls-0.17.1/zls    # binário do ZLS
```

Seleção de versão: para cada um (Zig e ZLS) é escolhida a **maior** pasta
`zig-X.Y.Z` / `zls-X.Y.Z` que contenha o binário, comparando os números
numericamente (`0.17.10` > `0.17.2`). Pastas sem o binário são ignoradas.
`$ANVIL_ZIG_VERSION` fixa uma versão específica (ex.: `0.17.1`); se ela não
existir, o programa sai com **37** e o caminho esperado claro. Quando as
versões do Zig e do ZLS diferem, o `doctor` emite um **aviso** (sem falhar).

Se algum binário estiver ausente, o programa sai com o código **37** e
reporta os caminhos faltantes em stderr.

## Cache

O cache de compilação do Zig é persistente e fica em
`$XDG_CACHE_HOME/anvil-zig` (ou `~/.cache/anvil-zig`), com subpastas `local`
e `global` — seguro para compilações simultâneas (o Zig coordena o acesso).
Apenas o binário e as saídas vão para uma pasta temporária, apagada ao fim;
nada é criado na pasta do projeto (nem `.zig-cache`, nem `zig-out`).

`$ANVIL_ZIG_CACHE_DIR` sobrescreve a raiz do cache **local e global juntos**
(usado pelos testes para isolar numa pasta temporária); sem ele, valem
`$XDG_CACHE_HOME` e `~/.cache`.

### Limite de compilação adaptativo

A primeira compilação com o cache global vazio compila a std e pode levar
alguns minutos (~130 s nesta máquina). Para não estourar o limite padrão
nesse caso, o cache global guarda um **marcador** por versão do Zig e por
modo (arquivo solto `file` ou projeto `project`), em `global/markers/`,
gravado só depois de uma compilação com sucesso. Enquanto o marcador não
existe, o limite padrão de compilação é **600000 ms**; com o marcador,
**120000 ms**. Um `--timeout-ms` / `timeout_ms` informado pelo chamador vale
sempre como foi passado. Se o prazo estoura com o cache ainda não pronto, o
diagnóstico de tempo limite avisa que é a primeira compilação com cache
vazio e que pode levar alguns minutos. A compilação do `zig_run` segue a
mesma regra (o `timeout_ms` do `zig_run` limita a execução, não a compilação).

## Comandos

```
anvil-zig <comando>
```

| Comando | Descrição |
|---|---|
| `doctor` | Verifica a toolchain e mostra versão e caminho do Zig e do ZLS. |
| `build <alvo> [--single] [--timeout-ms N]` | Compila. `<alvo>` é um `.zig`, um `build.zig` ou a pasta de um projeto: havendo `build.zig` na pasta ou acima, usa `zig build`; senão `zig build-exe`. |
| `test <alvo> [--single] [--timeout-ms N]` | Testa. Com projeto usa `zig build test`; senão `zig test`. |
| `run <alvo> [--single] [--bin NOME] [-- argumentos]` | Compila e executa no terminal herdando stdin/stdout/stderr, sem limite de tempo nem de saída. |
| `search <nome>` | Procura declarações `pub` pelo nome exato na biblioteca padrão (`lib/std`). Nome extinto devolve a ficha de migração correspondente; sem ficha, sugere nomes parecidos. Nomes qualificados (com ponto) saem com 2 sugerindo `members`. |
| `members <tipo> [--grep <termo>]` | Lista campos, funções e tipos/constantes de um tipo ou namespace da `std` (ex.: `std.process.Init`, `std.Io.Dir`, `std.ArrayList(u8)`) via autocompletar do ZLS em documento em memória. |
| `scan <arquivo.zig \| pasta>` | Varre código Zig sem compilar e lista de uma vez APIs removidas (via ZLS) e sintaxes antigas (padrões simbólicos), com as fichas de migração correspondentes. |
| `fmt <arquivo.zig>` | Formata o arquivo no lugar com `zig fmt`. |
| `langref <termo>` | Procura um termo na referência da linguagem (`doc/langref.html`) e mostra os trechos em texto puro. |
| `cards` | Lista as fichas de migração "antes -> agora" do Zig 0.17.1 como JSON (não precisa da toolchain). |
| `notes <termo>` | Procura um termo nas notas de versão oficiais (0.15.1, 0.16.0 e 0.17.0), embutidas em texto puro (não precisa da toolchain). |
| `update [--apply]` | Compara a versão instalada com a estável mais nova do índice oficial do Zig; `--apply` baixa, confere o sha256, instala ao lado da atual e lista as fichas vencidas. |
| `mcp` | Servidor MCP por stdio (JSON-RPC 2.0). |

Caches e binários temporários vão para diretórios temporários: nenhum
artefato é deixado ao lado dos fontes.

### Saídas e códigos de saída

- `build` / `test`: no **modo projeto** (havendo `build.zig`) o stdout é
  sempre o objeto `{"project": "<pasta absoluta>", "diagnostics": [...]}`
  (mais `cards` quando a falha casa uma ficha), inclusive no sucesso
  (`diagnostics` vazio). Os caminhos dos diagnósticos são absolutos. No
  **modo arquivo solto** (fora de projeto, ou com `--single`) o stdout é o
  array JSON de diagnósticos, vazio em caso de sucesso. Cada diagnóstico tem
  `{"file", "line", "column", "message"}` e, omitidos do JSON quando vazios:
  - `detail`: saída do teste antes do stack trace (ex.: `expected 3, found 2`
    ou o diff do `expectEqualStrings`), a linha do alocador em vazamentos,
    as linhas do log em `std.log.err`, ou quantos testes não rodaram após
    pânico no modo solto — sem indentação do `zig build` nem espaços nas
    pontas, limitado a 2000 caracteres (`... [cortado]`);
  - `notes`: lista de notas do compilador (`[{"file", "line", "column",
    "message"}]`) que seguem cada erro, também com caminhos absolutos.
  Nos testes (solto e projeto), cada problema vira um diagnóstico na ordem da
  saída, apontado para o primeiro frame fora da toolchain: falha
  (`teste 'NOME' falhou[: ERRO]`), vazamento de memória
  (`teste 'NOME' vazou memória`), pânico/sinal
  (`teste 'NOME' derrubou o processo: ...`) e erro registrado via
  `std.log.err` (`teste 'NOME' registrou erro no log`); um teste que falha e
  vaza gera dois diagnósticos.
  `--timeout-ms N` limita a compilação/teste (faixa 1–600000; padrão adaptativo:
  120000 com o cache pronto, 600000 na primeira vez); ao estourar, a árvore de
  processos é morta e um diagnóstico com "tempo limite" é emitido (exit 1). Se
  stdout + stderr da compilação/teste passarem de 16 MiB em disco, a árvore
  também é encerrada com diagnóstico de limite de saída. O progresso do Zig vai
  para stderr.
- `run`: compila (reaproveitando o mesmo fluxo de projeto/escolha de executável
  do `zig_run`) e executa o programa no terminal herdando stdin, stdout e
  stderr, sem limite de tempo nem de saída. Argumentos do programa vão após
  `--`; `--single` força arquivo solto e `--bin NOME` escolhe o executável em
  projetos com vários binários em `<prefixo>/bin`. Sai com o código de saída do
  programa (ou `128 + sinal` se morrer por sinal). Se não compilar, imprime em
  stdout o mesmo JSON do `build` e sai com 1. Ctrl+C encerra os dois processos
  e remove a pasta temporária.
- `search`: stdout é `{"matches": [{"file", "line", "signature", "doc"}],
  "truncated", "cards", "suggestions"}` — até 50 ocorrências; `doc` é o
  comentário `///` acima da declaração ou `null`. Quando o nome é uma API
  extinta com ficha de migração, `cards` traz a ficha; sem ficha,
  `suggestions` traz até 10 nomes parecidos da `lib/std` (distância de
  edição ou substring). Lista vazia também é sucesso (exit 0). Nome
  qualificado (com ponto, ex.: `std.Io.Dir.openFile`) sai com código 2
  indicando o comando `members` pronto.
- `members`: stdout é texto puro compacto, uma linha por membro, agrupado
  em `campos:`, `funções:` e `tipos e constantes:` (seções vazias não
  aparecem), com a primeira frase da documentação em até 120 caracteres.
  Exige que `<tipo>` comece com `std` (aceita argumentos de tipo como
  `std.ArrayList(u8)` e `std.StringHashMap(usize)`). `--grep <termo>`
  filtra o nome sem diferenciar maiúsculas; quando deixa 5 membros ou
  menos, mostra a documentação inteira deles indentada embaixo; sem
  casamento, avisa quantos membros o tipo tem (exit 0). Tipo inexistente
  sai com código 1 dizendo até onde o caminho existe, com até 5 nomes
  parecidos do último trecho válido e a ficha de migração, se houver. Para
  uma função que não devolve `type`, informa que é função e mostra a
  assinatura.
- `scan`: stdout é JSON compacto
  `{"files", "findings": [{"file", "line", "column", "name", "card", "suggestions"?}], "cards", "truncated"}`
  (linha e coluna contam de 1; teto de 200 achados; cada ficha citada
  aparece uma vez só em `cards`; `suggestions` só aparece quando não há
  ficha, com até 3 nomes parecidos do trecho válido). Em pastas, percorre
  todos os `.zig` sem seguir links simbólicos e sem entrar em pastas
  iniciadas por ponto, `zig-out` e `zig-pkg`. Sai com 0 sem achados, 1 com
  achados (ou erro), 2 se o caminho não existe e 37 sem o ZLS.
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
  São **62 fichas verificadas**, cobrindo Writergate (`std.Io`),
  `std.fs` → `std.Io.Dir`, argumentos de processo, alocadores, threads,
  `Child`, `ArrayList`, `PriorityQueue`, listas intrusivas, `BitSet`/`EnumSet`,
  `mem`/`fmt`, tempo, `@Type`/`@typeInfo`/`@cImport`, `async`/`await`,
  `errdefer`, `void{}`, `packed union`, JSON/ZON e `build.zig`/`build.zon`. Os
  dois lados de cada ficha são verificados contra o Zig instalado pelos testes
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
| 1 | Falha de compilação/teste/formatação, achados em `scan`, tipo inexistente em `members`, erro de escolha de `--bin` em `run`, erro de I/O ou falha do `update` (rede, índice, sha256). |
| 2 | Uso incorreto (argumentos faltando/sobrando, arquivo inexistente, comando desconhecido). |
| 37 | Toolchain não encontrada. |
| N / 128+S | Em `run`, código de saída do programa executado (`128 + sinal` se morto por sinal). |

## Servidor MCP

```sh
anvil-zig mcp
```

JSON-RPC 2.0 por stdio, uma mensagem por linha; stdout é reservado ao
protocolo. Suporta `initialize` (versão `2024-11-05`), `ping`, `tools/list`
e `tools/call`. O `initialize` devolve um campo `instructions` com um guia
curto (≤ 2500 caracteres) das mudanças de API e do fluxo de migração para
código antigo (`zig_scan` primeiro → aplicar as fichas → `zig_build`). O
stdin fechado (EOF) encerra o servidor. Erros de ferramenta viram `isError: true` no resultado; o servidor continua
rodando. Em todas as ferramentas, qualquer parâmetro fora do `inputSchema` é
rejeitado com erro JSON-RPC `-32602` indicando qual parâmetro foi enviado e
quais a ferramenta aceita.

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
| `zig_build` | `file`, `single`, `timeout_ms` (opcionais) | Diagnósticos como JSON; no modo projeto `{"project", "diagnostics"}` (mais `cards` quando a falha casa uma API que mudou). `single: true` força arquivo solto; `timeout_ms` (1–600000) tem padrão adaptativo: 120000 com cache pronto, 600000 na primeira vez. |
| `zig_test` | `file`, `single`, `timeout_ms` (opcionais) | Como `zig_build`, incluindo falhas de teste como diagnósticos. |
| `zig_fmt` | `file` | `{"changed", "diagnostics"}`; formata no lugar. |
| `zig_run` | `file`, `args`, `stdin`, `bin`, `single`, `timeout_ms` (opcionais) | `{"exit_code", "timed_out", "stdout", "stderr", "diagnostics"}`; acrescenta `"project"` e `"ran"` em projeto, `"signal"` quando morto por sinal, `"output_limit": true` se passar de 16 MiB em disco, e `"cards"` em falha de compilação que casa ficha. |
| `zig_search` | `name` | `{"matches", "truncated", "cards", "suggestions"}` com declarações `pub` da `lib/std`; nome extinto traz a ficha, sem ficha traz sugestões. Nome qualificado (com ponto) devolve `isError` com a chamada pronta de `zig_members`. |
| `zig_members` | `type`, `filter` (opcional) | Campos, funções e tipos/constantes de um tipo/namespace da `std` em texto puro compacto via ZLS; com `filter` deixando até 5 membros, mostra a documentação inteira. Tipo inexistente devolve `isError` com prefixo válido, até 5 nomes parecidos e ficha de migração. |
| `zig_scan` | `file` | Varre um `.zig` ou pasta sem compilar e devolve JSON compacto `{"files", "findings", "cards", "truncated"}` (teto de 200 achados; até 3 sugestões sem ficha). Achados não marcam `isError`. |
| `zig_langref` | `term` | Trechos da referência da linguagem em texto puro (título, âncora e corpo). |
| `zig_cards` | — | Array JSON com as 62 fichas de migração "antes -> agora" (`id`, `before`, `after`, `explanation`, `source`). |
| `zig_notes` | `term` | Trechos das notas de versão oficiais (0.15.1 a 0.17.0) em texto puro, com a versão em cada cabeçalho. |
| `zig_hover` | `file`, `line`, `column` | Texto do hover do ZLS (assinatura e documentação) na posição. |

Detalhes do `zig_run`:

- Compila e executa o alvo, capturando stdout/stderr, com `args` (lista de
  textos) e `stdin` (texto enviado via arquivo na pasta temporária, sem risco
  de deadlock em pipe; sem ele, entrada vazia). Aceita `.zig`, `build.zig` ou
  a pasta do projeto; `single: true` força arquivo solto.
- No modo projeto, após `zig build --prefix`, inspeciona os executáveis em
  `<prefixo>/bin`:
  - um só: roda direto na pasta do projeto com `"ran": "bin/<nome>"`;
  - vários: exige `"bin"` (sem ele, ou com nome inexistente, devolve `isError`
    listando os executáveis disponíveis);
  - nenhum: cai para `zig build run` com `args` após `--` e `stdin`, e
    `"ran": "zig build run"`.
- `timeout_ms` vale para a **execução do programa**, não para a compilação
  (que usa o padrão adaptativo: 120000 ms com cache pronto, 600000 ms na
  primeira vez). Padrão: **7300 ms**; intervalo aceito: 1 a 300000 ms.
- Ao estourar o prazo, a **árvore inteira** de processos é morta e `timed_out`
  é `true`. Se `stdout + stderr` passarem de **16 MiB** em disco, a árvore
  também é morta e o JSON inclui `"output_limit": true` (o campo só aparece
  quando `true`; o teto de 16 MiB vale também para `zig build`/`zig test`).
- Na resposta do `zig_run`, cada fluxo (`stdout` e `stderr`) traz no máximo
  **32 KiB**: os primeiros 24 KiB e os últimos 8 KiB cortados em fronteira de
  caractere UTF-8, com `[... N bytes omitidos ...]` no meio, lendo só as
  pontas do arquivo em disco.
- Quando o programa morre por sinal (ex.: pânico = `SIGABRT`), `exit_code` é
  `null` e o JSON inclui `"signal"` (`SIGABRT`, `SIGSEGV`, `SIGILL`, `SIGFPE`,
  `SIGBUS`, `SIGKILL`, `SIGTERM`, `SIGPIPE`, ou o número para outros sinais).
- Se a compilação falhar, `exit_code` é `null`, `diagnostics` traz os erros,
  `cards` aparece quando casar uma ficha de migração e `stderr` fica vazio
  quando os diagnósticos já foram entendidos.
- `isError` marca erro de compilação, erro de seleção de `bin`,
  `exit_code != 0`, morte por sinal, tempo limite ou limite de saída.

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
- São 62 fichas verificadas; os testes compilam os dois lados de todas em
  paralelo (no máximo 4 compilações simultâneas, com `-fno-emit-bin` nas
  fichas de arquivo único e fila compartilhada entre as threads).
- Quando `zig_build` ou `zig_test` falha com um erro que casa uma ficha
  (ex.: `struct 'fs' has no member named 'cwd'`), o JSON passa a ser
  `{"diagnostics": [...], "cards": [...]}` (no modo projeto, com `project`
  junto); sem ficha correspondente, continua o array simples de diagnósticos
  (ou `{"project", "diagnostics"}` no modo projeto).
- `zig_cards`, `anvil-zig cards`, `zig_notes` e `anvil-zig notes` são
  dados estáticos: funcionam mesmo sem a toolchain.

Detalhes do `zig_hover` e do `zig_members`:

- Ambos compartilham a mesma sessão LSP sobre stdio com o ZLS instalado
  (`toolchain/zls-0.17.1/zls`), apontando o Zig da toolchain via
  `zig_exe_path` e pedindo documentação em `plaintext`. Orçamento total da
  sessão: 60 segundos.
- `zig_hover`: abre o arquivo do disco (`didOpen`) e devolve o texto do
  hover na posição (`line` e `column` base 0, coluna em UTF-16); posição
  sem símbolo devolve "Sem hover para esta posição.".
- `zig_members` / `anvil-zig members`: usa documentos apenas em memória
  (`didOpen`, nada gravado no disco) na mesma sessão ZLS para consultar
  estáticos/namespace, campos/métodos de instância e, em caso de tipo
  inexistente, o último trecho existente do caminho. Funções presentes nas
  duas consultas aparecem uma vez só, mantendo a assinatura com `self`.

## Licença

MIT.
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
| `help`, `--help`, `--version` | Mostra a ajuda ou a versão no stdout e sai com 0. |
| `doctor` | Verifica a toolchain e mostra versão e caminho do Zig e do ZLS. |
| `build <alvo> [--single] [--libc] [--timeout-ms N]` | Compila. `<alvo>` é um `.zig`, um `build.zig` ou a pasta de um projeto: havendo `build.zig` na pasta ou acima, usa `zig build`; senão `zig build-exe`. `--libc` liga um arquivo solto com a libc (para `std.heap.c_allocator` ou `extern "c"`); em projeto é erro (sai com 2), pois lá vale `.link_libc = true` no `build.zig`. |
| `test <alvo> [--single] [--libc] [--timeout-ms N]` | Testa. Com projeto usa `zig build test`; senão `zig test`. |
| `run <alvo> [--single] [--libc] [--bin NOME] [-- argumentos]` | Compila e executa no terminal herdando stdin/stdout/stderr, sem limite de tempo nem de saída. |
| `search <nome>` | Procura declarações `pub` pelo nome exato na biblioteca padrão (`lib/std`). Nome extinto devolve a ficha de migração correspondente; sem ficha, sugere nomes parecidos. Nomes qualificados (com ponto) saem com 2 sugerindo `members`. |
| `members <tipo> [--grep <termo>]` | Lista campos, funções e tipos/constantes de um tipo ou namespace da `std` (ex.: `std.process.Init`, `std.Io.Dir`, `std.ArrayList(u8)`) via autocompletar do ZLS em documento em memória. |
| `scan <arquivo.zig \| pasta>` | Varre código Zig sem compilar e lista de uma vez APIs removidas (via ZLS) e sintaxes antigas (padrões simbólicos), com as fichas de migração correspondentes. |
| `fmt <arquivo.zig>` | Formata o arquivo no lugar com `zig fmt`. |
| `langref <termo>` | Procura um termo na referência da linguagem (`doc/langref.html`, incluindo subseções `h3`/`h4`) e mostra os trechos em texto puro (teto de 9000 caracteres). |
| `cards [--grep <termo>]` | Lista as fichas de migração "antes -> agora" do Zig 0.17.1 como JSON (`--grep` filtra e limita a 8; não precisa da toolchain). |
| `notes <termo>` | Procura um termo nas notas de versão oficiais (0.17.0, 0.16.0 e 0.15.1), embutidas em texto puro (teto de 9000 caracteres; não precisa da toolchain). |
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
  Erros que o Zig dá sem `arquivo:linha:coluna` (símbolo indefinido no link,
  passo inexistente, comando do build que falhou) trazem o motivo em `message`
  e o contexto em `detail`, apontados para `1:1` do arquivo ou do `build.zig`;
  pânico dentro do `build.zig` aponta para a linha do usuário.
  Nos testes (solto e projeto), cada problema vira um diagnóstico na ordem da
  saída, apontado para o primeiro frame fora da toolchain: falha
  (`teste 'NOME' falhou[: ERRO]`), vazamento de memória
  (`teste 'NOME' vazou memória`), pânico/sinal
  (`teste 'NOME' derrubou o processo: ...`) e erro registrado via
  `std.log.err` (`teste 'NOME' registrou erro no log`); um teste que falha e
  vaza gera dois diagnósticos.
  `--timeout-ms N` limita a compilação/teste (faixa 1–600000; padrão adaptativo:
  120000 com o cache pronto, 600000 na primeira vez); ao estourar, a árvore de
  processos é morta e um diagnóstico com "tempo limite" é emitido (exit 1). Um
  teste travado é nomeado (`teste 'NOME' travou: ...`), com o que ele imprimiu
  em `detail`. Em projeto, para isso, cada teste pode usar até 80% do limite
  (96 s no padrão de 120 s); se um teste é só demorado, aumente o limite. Com
  limite curto, a compilação pode não caber nos 20% restantes; aí a mensagem é
  a genérica e sugere aumentar o limite. Se
  stdout + stderr da compilação/teste passarem de 16 MiB em disco, a árvore
  também é encerrada com diagnóstico de limite de saída. O progresso do Zig vai
  para stderr.
- `build` em projeto cujo passo padrão não compila nada (comum em biblioteca
  que só tem o passo `test`) sai com 0, como o Zig, mas traz `"warning"` no
  objeto: o código não foi verificado; use `test`.
- `test` que dá certo sem rodar nenhum teste também avisa: nenhum teste
  coletado (o Zig só pega os de outro arquivo citado em um bloco `test` do
  arquivo raiz), todos pulados, ou passo `test` que não executa nada. O aviso
  vai para stderr e, em projeto, para `"warning"`; o `zig_test` do MCP traz
  `"warning"` também em arquivo solto. Projeto com executor de testes próprio
  não é avisado, porque o Zig não conta os testes dele.
- `run`: compila (reaproveitando o mesmo fluxo de projeto/escolha de executável
  do `zig_run`) e executa o programa no terminal herdando stdin, stdout e
  stderr, sem limite de tempo nem de saída. Argumentos do programa vão após
  `--`; `--single` força arquivo solto e `--bin NOME` escolhe o executável em
  projetos com vários binários em `<prefixo>/bin`. Sai com o código de saída do
  programa (ou `128 + sinal` se morrer por sinal). Se não compilar, imprime em
  stdout o mesmo JSON do `build` e sai com 1. Com Ctrl+C o programa
  tem até 10 s para encerrar sozinho (o código de saída dele é mantido); um
  segundo Ctrl+C, ou o fim do prazo, mata o programa na hora. A pasta
  temporária é removida nos dois casos.
- `search`: stdout é `{"matches": [{"file", "line", "signature", "doc"}],
  "truncated", "cards", "suggestions"}` — até 50 ocorrências; `doc` é o
  comentário `///` acima da declaração ou `null`. Quando o nome é uma API
  extinta com ficha de migração, `cards` traz a ficha; sem ficha,
  `suggestions` traz até 10 nomes parecidos da `lib/std` (distância de
  edição ou substring). Lista vazia também é sucesso (exit 0). Nome
  qualificado (com ponto, ex.: `std.Io.Dir.openFile`) sai com código 2
  indicando o comando `members` pronto.
- `members`: stdout é texto puro compacto, uma linha por membro (no máximo
  200 caracteres por linha, cortando assinaturas longas com `...`), agrupado
  em `campos:`, `funções:` e `tipos e constantes:` (seções vazias não
  aparecem), com a primeira frase da documentação quando cabe na linha. Se
  o total passar de 12000 caracteres, encurta por
  etapas e para na primeira que couber: (1) tira os comentários, mantendo
  `// descontinuado` e a frase original; (2) deixa só `// descontinuado`;
  (3) mantém a assinatura só dos campos e das funções de uso comum, e lista
  pelos nomes os tipos e constantes, as funções descontinuadas e as
  implementações internas de vtable; (4) lista só os nomes. Em (3) e (4) a
  última linha orienta a usar
  `filter` / `--grep`. Exige que `<tipo>` comece com `std` (aceita
  argumentos de tipo como `std.ArrayList(u8)` e `std.StringHashMap(usize)`).
  `--grep <termo>` filtra o nome sem diferenciar maiúsculas; quando deixa 5
  membros ou menos, mostra a assinatura e a documentação inteiras deles; sem
  casamento, avisa quantos membros o tipo tem (exit 0). Tipo inexistente
  sai com código 1 dizendo até onde o caminho existe, com até 5 nomes
  parecidos do último trecho válido e a ficha de migração, se houver. Para
  uma função que não devolve `type`, informa que é função e mostra a
  assinatura.
- `scan`: stdout é JSON compacto
  `{"files", "findings": [{"file", "line", "column", "name", "card", "suggestions"?}], "cards", "truncated"}`
  (linha e coluna contam de 1, coluna em bytes; teto de 200 achados; cada ficha citada
  aparece uma vez só em `cards`; builtins que o Zig instalado não tem, como
  `@intToEnum`, e tags antigas em `switch (@typeInfo(T))` também são achados;
  `suggestions` só aparece quando não há
  ficha (ou com o nome novo de um builtin renomeado), com até 3 nomes parecidos do trecho válido). Em pastas, percorre
  todos os `.zig` sem seguir links simbólicos e sem entrar em pastas
  iniciadas por ponto, `zig-out` e `zig-pkg`. Sai com 0 sem achados, 1 com
  achados (ou erro), 2 se o caminho não existe e 37 sem o ZLS.
- `fmt`: stdout é `{"changed", "diagnostics"}`. Erro de sintaxe sai com
  código 1, mantém o arquivo intacto e traz diagnósticos localizados.
- `langref`: stdout é texto puro (mesma saída do MCP) com as seções e
  subseções (`h2`, `h3`, `h4`) que casam o termo por palavra inteira sem
  diferenciar maiúsculas (ou pedaço de palavra, se nada casar por palavra
  inteira). Ordem: título igual ao termo (até 6000 caracteres), termo no
  título (até 2000 caracteres) e citações no corpo (trecho de até 700
  caracteres ao redor da primeira citação, cortado em fim de linha). Teto
  total de 9000 caracteres e linha final com os títulos de até 15 outras
  seções que citam o termo. Nenhum trecho também é sucesso.
- `cards`: sem opção, stdout é o array JSON formatado de todas as fichas
  (`[{"id", "before", "after", "explanation", "source"}]`); com
  `--grep <termo>`, traz até 8 fichas inteiras que casam no `id`,
  `explanation` ou `before` (id exato traz só aquela), indicando quantas
  ficaram de fora; nada encontrado imprime aviso e sai com 0. `before` é o
  trecho antigo que não compila mais, `after` o equivalente que compila no
  Zig 0.17.1 e `source` a origem (notas oficiais ou arquivo da `lib/std`).
  São **89 fichas verificadas**, cobrindo Writergate (`std.Io`),
  `std.fs` → `std.Io.Dir`, argumentos de processo, alocadores e
  `std.mem.page_size` (`heap-page-size`), threads,
  `Child`, `ArrayList`, `PriorityQueue`, listas intrusivas, `BitSet`/`EnumSet`,
  `mem`/`fmt`, tempo, `@Type`/`@typeInfo`/`@cImport`, `async`/`await`,
  `errdefer`, `void{}`, `packed union`, JSON/ZON e `build.zig`/`build.zon`. Os
  dois lados de cada ficha são verificados contra o Zig instalado pelos testes
  (o `before` precisa falhar e o `after` compilar); as reprovadas ficam
  registradas em `FICHAS-PENDENTES.md`.
- `notes`: stdout é texto puro (mesma saída do MCP) no formato
  `== Zig <versão>: <título> ==`, usando o mesmo motor de busca, ordenação
  e teto de 9000 caracteres do `langref`, com as versões da mais nova para
  a mais velha dentro de cada grupo (0.17.0 → 0.16.0 → 0.15.1). Nenhum
  trecho também é sucesso.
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
protocolo. Suporta `initialize` (versões `2025-11-25`, `2025-06-18`,
`2025-03-26` e `2024-11-05`; pedida outra, responde com a mais nova), `ping`,
`tools/list`, `tools/call` e lotes JSON-RPC. Linha inválida (inclusive fora de
UTF-8) devolve erro `-32700` e o servidor segue rodando. O `initialize` devolve um campo `instructions` com um guia
curto (≤ 4000 caracteres; o Claude Code corta em 4096) das mudanças de API e do fluxo de migração para
código antigo (`zig_scan` primeiro → aplicar as fichas → `zig_build`). O
stdin fechado (EOF) encerra o servidor. Erros de ferramenta viram `isError: true` no resultado; o servidor continua
rodando. Todas as respostas JSON das ferramentas MCP são compactas (uma
linha, sem espaços extras); na CLI o JSON continua formatado (exceto `scan`).
Em todas as ferramentas, qualquer parâmetro fora do `inputSchema` é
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
| `zig_build` | `file`, `single`, `libc`, `timeout_ms` (opcionais) | Diagnósticos como JSON; no modo projeto `{"project", "diagnostics"}` (mais `cards` quando a falha casa uma API que mudou). `single: true` força arquivo solto; `libc: true` liga o arquivo solto com a libc; `timeout_ms` (1–600000) tem padrão adaptativo: 120000 com cache pronto, 600000 na primeira vez. |
| `zig_test` | `file`, `single`, `libc`, `timeout_ms` (opcionais) | Como `zig_build`, incluindo falhas de teste como diagnósticos. |
| `zig_fmt` | `file` | `{"changed", "diagnostics"}`; formata no lugar. |
| `zig_run` | `file`, `args`, `stdin`, `bin`, `single`, `libc`, `timeout_ms` (opcionais) | `{"exit_code", "timed_out", "stdout", "stderr", "diagnostics"}`; acrescenta `"project"` e `"ran"` em projeto, `"signal"` quando morto por sinal, `"output_limit": true` se passar de 16 MiB em disco, e `"cards"` em falha de compilação que casa ficha. |
| `zig_search` | `name` | `{"matches", "truncated", "cards", "suggestions"}` com declarações `pub` da `lib/std`; nome extinto traz a ficha, sem ficha traz sugestões. Nome qualificado (com ponto) devolve `isError` com a chamada pronta de `zig_members`. |
| `zig_members` | `type`, `filter` (opcional) | Campos, funções e tipos/constantes de um tipo/namespace da `std` em texto puro compacto via ZLS (linhas até 200 chars; acima de 12000 encurta por etapas: tira comentários, deixa assinatura só em campos e funções de uso comum e, por último, só os nomes por seção); com `filter` deixando até 5 membros, mostra assinatura e documentação inteiras. Tipo inexistente devolve `isError` com prefixo válido, até 5 nomes parecidos e ficha de migração. |
| `zig_scan` | `file` | Varre um `.zig` ou pasta sem compilar e devolve JSON compacto `{"files", "findings", "cards", "truncated"}` (teto de 200 achados; até 3 sugestões sem ficha). Acusa também métodos antigos em valores (`file.readAll(...)`): pelo tipo de quem chama ou, sem ele, só nomes inconfundíveis que o projeto não define. Achados não marcam `isError`. |
| `zig_langref` | `term` | Trechos das seções e subseções (`h2`/`h3`/`h4`) da referência em texto puro (teto de 9000 caracteres + até 15 outras seções no fim). |
| `zig_cards` | `term` (opcional) | Sem `term`, índice compacto em texto (`id: explicação`, uma linha por ficha). Com `term`, até 8 fichas inteiras em JSON compacto (id exato traz só aquela). |
| `zig_notes` | `term` | Trechos das notas de versão oficiais (0.17.0 a 0.15.1, mais nova primeiro por grupo) em texto puro (teto de 9000 caracteres + até 15 outras seções no fim). |
| `zig_hover` | `file`, `line`, `column` | Texto do hover do ZLS na posição (`line` e `column` base 1, coluna em bytes, como nos diagnósticos); sem símbolo devolve a linha de código. |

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

Detalhes do `zig_langref` e do `zig_notes`:

- Compartilham o mesmo motor de busca e formatação (e a CLI produz a mesma
  saída). O `doc/langref.html` é dividido em seções e subseções (`h2`, `h3`
  e `h4`, ignorando versão e índice); as notas `0.17.0`, `0.16.0` e `0.15.1`
  entram da versão mais nova para a mais velha.
- Casamento por palavra inteira (vizinhos não são letra, número nem `_`),
  sem diferenciar maiúsculas (termos com `@` ou `.` funcionam igual); se
  nada casar por palavra inteira, recua para pedaço de palavra.
- Ordem: título igual ao termo (até 6000 caracteres), termo no título (até
  2000 caracteres) e citações no corpo (trecho de até 700 caracteres em
  volta da primeira citação, cortado em fim de linha). Nas notas, dentro de
  cada grupo, a versão mais nova vem primeiro.
- Teto total da resposta: **9000 caracteres**. Quando sobram seções além
  do teto, uma linha final lista até **15** outros títulos para consulta
  direta pelo nome. Nenhum trecho não é erro.

Detalhes das fichas de migração (`zig_cards`, `cards` e o anexo em
`zig_build`/`zig_test`):

- Cada ficha traz `id`, `before` (trecho antigo que falha), `after`
  (trecho novo que compila), `explanation` curta e `source` (origem: notas
  oficiais ou arquivo da `lib/std`). Os dois lados são compilados de
  verdade nos testes com o Zig instalado: o `before` precisa falhar e o
  `after` compilar; ficha reprovada vai para `FICHAS-PENDENTES.md`.
- São **89 fichas verificadas**; os testes compilam os dois lados de todas em
  paralelo (no máximo 4 compilações simultâneas, com `-fno-emit-bin` nas
  fichas de arquivo único e fila compartilhada entre as threads).
- No MCP, `zig_cards` sem `term` devolve o índice compacto em texto (uma
  linha `id: explicação` por ficha, explicação cortada em 110 caracteres,
  mais a instrução de como pedir a ficha inteira). Com `term`, devolve até
  8 fichas inteiras em JSON compacto (id exato traz só aquela; senão busca
  em `id`, `explanation` e `before`, indicando quantas ficaram de fora).
  Na CLI, `anvil-zig cards` mantém o JSON completo formatado e aceita
  `--grep <termo>`.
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
  hover na posição (`line` e `column` base 1, como nos diagnósticos — `0` é
  recusado com `-32602`; a coluna é em bytes, como o Zig conta, e é convertida para UTF-16
  internamente). Posição sem símbolo devolve a linha de código que está lá
  para facilitar o ajuste da coluna.
- `zig_members` / `anvil-zig members`: usa documentos apenas em memória
  (`didOpen`, nada gravado no disco) na mesma sessão ZLS para consultar
  estáticos/namespace, campos/métodos de instância e, em caso de tipo
  inexistente, o último trecho existente do caminho. Funções presentes nas
  duas consultas aparecem uma vez só, mantendo a assinatura com `self`.
  Cada linha fica em no máximo 200 caracteres (assinatura cortada com
  `...`), exceto com filtro que deixe 5 membros ou menos (assinatura e
  documentação inteiras). Acima de 12000 caracteres encurta nas mesmas
  etapas descritas em `members`.

## Licença

MIT.
<div align="center">

<img src="assets/anvil-zig.svg" alt="Logo do anvil-zig" width="96">

# anvil-zig

**Ferramenta de apoio ao desenvolvimento [Zig](https://ziglang.org) em Linux — pela CLI ou como servidor MCP.**

Compila, testa, executa, formata, varre código legado sem compilar, consulta a `std` / ZLS / `langref` / notas oficiais e entrega **90 fichas de migração verificadas** para o Zig 0.17.1.

[![Rust](https://img.shields.io/badge/Rust-edition_2021-orange?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Zig](https://img.shields.io/badge/Zig-0.17.1-f7a41d?logo=zig&logoColor=white)](https://ziglang.org)
[![Plataforma](https://img.shields.io/badge/plataforma-Linux-2c3e50?logo=linux&logoColor=white)](#-requisitos)
[![Protocolo](https://img.shields.io/badge/MCP-stdio_JSON--RPC_2.0-4c8bf5)](#-servidor-mcp)
[![Licença](https://img.shields.io/badge/licen%C3%A7a-GPL--3.0--or--later-2ea44f)](LICENSE)

[**🚀 Instalação**](#-instalação-rápida) · [**🧰 Comandos CLI**](#-comandos-cli) · [**🤖 Servidor MCP**](#-servidor-mcp) · [**📇 Fichas (90)**](#-fichas-de-migração) · [**⚖️ Licença**](#-licença)

</div>

---

## ✨ O que ele faz

| Área | Recursos |
|---|---|
| **🔨 Compilar, testar e rodar** | Suporta arquivo solto e projeto (`build.zig`), `--single`, `--libc` (arquivo solto), `--bin`, `--timeout-ms`, cache persistente sem sujar o projeto e encerramento da árvore inteira de processos em timeout ou limite de saída. |
| **🩺 Diagnósticos precisos** | Caminhos absolutos, notas do compilador, erros sem localização (link, passo inexistente, pânico no `build.zig`), erros dentro da `std` apontados para a linha do usuário, e classificação de falhas de teste (falha, vazamento, pânico/sinal, `std.log.err`, travamento). |
| **🔍 Varredura e migração** | `scan` detecta APIs removidas (via ZLS), métodos antigos em valores, builtins extintos ou com contagem antiga de argumentos, *clobbers* de `asm` em texto, tags antigas de `switch (@typeInfo(T))` e sintaxes legadas — tudo sem compilar. |
| **📚 Consulta integrada** | `search` (declarações `pub` da `lib/std` e *builtins*), `members` (membros de tipos/namespaces via ZLS em memória), `hover` (LSP), `langref` (referência da linguagem) e `notes` (notas oficiais 0.15.1–0.17.0 embutidas). |
| **📇 90 fichas verificadas** | Pares `"antes -> agora"` compilados de verdade nos testes contra o Zig 0.17.1 (`before` precisa falhar; `after` precisa compilar), anexados automaticamente quando `build`/`test`/`run` falham em APIs quebradas. |
| **🔄 Atualização segura** | `update` compara com a estável mais nova no índice oficial do Zig; `--apply` baixa, confere o SHA-256, instala ao lado da versão atual e reporta fichas vencidas. |

## 🏗️ Arquitetura

```mermaid
flowchart LR
    Client["Cliente (Terminal ou Agente de IA)"]
    Anvil["anvil-zig (CLI / MCP stdio)"]
    Zig["Zig 0.17.x (build / test / fmt / std / langref)"]
    ZLS["ZLS (LSP em memória: hover / members / scan)"]
    Data["Dados embutidos (90 fichas + notas 0.15.1–0.17.0)"]
    Cache["Cache XDG (~/.cache/anvil-zig)"]

    Client -->|"CLI ou JSON-RPC 2.0"| Anvil
    Anvil --> Zig
    Anvil --> ZLS
    Anvil --> Data
    Zig --> Cache
    ZLS --> Cache
```

- **Linguagem:** Rust (edition 2021).
- **Dependências:** apenas `serde` e `serde_json`.
- **Sistema operacional:** somente Linux.

## ⚙️ Requisitos

- **Linux** (`x86_64` ou arquitetura suportada pelo seu Zig).
- **[Rust](https://www.rust-lang.org/tools/install)** (para compilar o `anvil-zig`).
- **Zig** e **ZLS** em uma pasta de toolchain (não incluídos neste repositório; veja [Toolchain](#-toolchain)).

> [!NOTE]
> Os comandos `cards` e `notes` (e `zig_cards` / `zig_notes` no MCP) funcionam mesmo **sem** a toolchain instalada, pois usam dados embutidos no binário.

## 🚀 Instalação rápida

```sh
git clone https://github.com/1155dosilicon/anvil-zig.git
cd anvil-zig

# Compilar em modo release e instalar em ~/.local/bin
cargo build --release
install -Dm755 target/release/anvil-zig ~/.local/bin/anvil-zig

# Rodar testes unitários e de integração
cargo test
```

> Os testes usam a toolchain de `$ANVIL_ZIG_HOME` ou da pasta `toolchain/`. Sem ela, `cargo test` falha avisando; para rodar só os testes que não precisam dela, defina `ANVIL_ZIG_TESTES_SEM_TOOLCHAIN=1`.

Verifique se tudo está pronto:

```sh
anvil-zig --version
ANVIL_ZIG_HOME=/caminho/para/toolchain anvil-zig doctor
```

## 🔧 Toolchain

A toolchain é procurada em:

1. `$ANVIL_ZIG_HOME`, se definida;
2. caso contrário, `<diretório atual>/toolchain`.

Estrutura esperada (várias versões podem coexistir lado a lado):

```text
toolchain/
├── zig-0.17.1/
│   ├── zig              # binário do Zig
│   ├── lib/std/         # biblioteca padrão
│   └── doc/langref.html # referência da linguagem
└── zls-0.17.1/
    └── zls              # binário do ZLS
```

**Regras de seleção:**

- Para Zig e ZLS, escolhe-se a **maior** pasta `zig-X.Y.Z` / `zls-X.Y.Z` que contenha o binário, comparando os números numericamente (`0.17.10` > `0.17.2`). Pastas sem o binário são ignoradas.
- `$ANVIL_ZIG_VERSION` fixa uma versão específica (ex.: `0.17.1`); se ela não existir, o programa sai com **37** mostrando o caminho esperado.
- Quando as versões do Zig e do ZLS diferem, o `doctor` emite um **aviso** (sem falhar).
- Se algum binário estiver ausente, o programa sai com código **37** e lista os caminhos faltantes em `stderr`.

### Variáveis de ambiente

| Variável | Função |
|---|---|
| `ANVIL_ZIG_HOME` | Pasta raiz da toolchain (`zig-X.Y.Z/` e `zls-X.Y.Z/`). |
| `ANVIL_ZIG_VERSION` | Fixa uma versão exata (ex.: `0.17.1`). |
| `ANVIL_ZIG_CACHE_DIR` | Sobrescreve a raiz do cache `local` e `global` juntos (útil para isolar testes). |
| `XDG_CACHE_HOME` | Define a base padrão do cache (`$XDG_CACHE_HOME/anvil-zig`, senão `~/.cache/anvil-zig`). |

## 💾 Cache e limite adaptativo

O cache de compilação do Zig é persistente em `$XDG_CACHE_HOME/anvil-zig` (ou `~/.cache/anvil-zig`), com subpastas `local` e `global` — seguro para compilações simultâneas. O binário gerado e as saídas vão para uma pasta temporária removida ao fim: **nenhum `.zig-cache` ou `zig-out` é criado na pasta do projeto** (inclusive nas consultas do ZLS).

| Estado do cache global | Limite padrão de compilação |
|---|---|
| **Vazio** (sem marcador em `global/markers/`) | `600 000 ms` (10 min) |
| **Aquecido** (após a 1ª compilação com sucesso) | `120 000 ms` (2 min) |

O marcador é gravado por versão do Zig e por modo (`file` ou `project`). Um `--timeout-ms` / `timeout_ms` explícito sempre prevalece. Em `zig_run`, o `timeout_ms` limita apenas a **execução** do programa, não a compilação.

## 🧰 Comandos CLI

```sh
anvil-zig <comando>
```

| Comando | Descrição |
|---|---|
| `help`, `--help`, `--version` | Mostra a ajuda ou a versão no `stdout` e sai com `0`. |
| `doctor` | Verifica a toolchain e mostra versão e caminho do Zig e do ZLS. |
| `build <alvo> [--single] [--libc] [--timeout-ms N]` | Compila arquivo `.zig`, `build.zig` ou pasta de projeto (`zig build` havendo `build.zig` na pasta ou acima; senão `zig build-exe`). `--libc` liga arquivo solto com a libc (`std.heap.c_allocator`, `extern "c"`); em projeto é erro (`2`), pois lá vale `.link_libc = true`. |
| `test <alvo> [--single] [--libc] [--timeout-ms N]` | Roda testes (`zig build test` em projeto; senão `zig test`). |
| `run <alvo> [--single] [--libc] [--bin NOME] [-- args]` | Compila e executa no terminal herdando `stdin`, `stdout` e `stderr`, sem limite de tempo nem de saída. |
| `search <nome>` | Procura declarações `pub` pelo nome exato em `lib/std` ou *builtins* (`@memcpy`). Nome extinto devolve a ficha de migração; sem ficha, sugere nomes parecidos. Nome qualificado (com `.`) sai com `2` sugerindo `members`. |
| `members <tipo> [--grep <termo>]` | Lista campos, funções e tipos/constantes de um tipo ou namespace da `std` (ex.: `std.process.Init`, `std.Io.Dir`, `std.ArrayList(u8)`) via autocompletar do ZLS em memória. |
| `scan <arquivo.zig \| pasta>` | Varre código Zig sem compilar e reporta APIs removidas, métodos antigos em valores, builtins/clobbers/tags antigos e sintaxes legadas, com fichas correspondentes. |
| `fmt <arquivo.zig>` | Formata o arquivo no lugar com `zig fmt`. |
| `langref <termo>` | Busca um termo em `doc/langref.html` (`h2`/`h3`/`h4`) e mostra os trechos em texto puro (teto de 9000 caracteres). |
| `cards [--grep <termo>]` | Lista as 90 fichas de migração `"antes -> agora"` em JSON (`--grep` filtra e limita a 8; não exige toolchain). |
| `notes <termo>` | Busca um termo nas notas de versão oficiais (`0.17.0`, `0.16.0`, `0.15.1`) embutidas em texto puro (teto de 9000 caracteres; não exige toolchain). |
| `update [--apply]` | Compara com a estável mais nova do Zig; `--apply` baixa, confere SHA-256, instala ao lado da atual e lista fichas vencidas. |
| `mcp` | Inicia o servidor MCP por `stdio` (JSON-RPC 2.0). |

### Códigos de saída

| Código | Significado |
|---|---|
| `0` | Sucesso. |
| `1` | Falha de compilação/teste/formatação, achados no `scan`, tipo inexistente em `members`, erro de `--bin` em `run`, erro de I/O ou falha no `update` (rede, índice, SHA-256). |
| `2` | Uso incorreto (argumentos inválidos/faltando/sobrando, arquivo inexistente, comando desconhecido, `--libc` em projeto). |
| `37` | Toolchain não encontrada. |
| `N` / `128+S` | Em `run`, código de saída do programa executado (`128 + sinal` se morto por sinal). |

<details>
<summary><b>📄 Detalhes das saídas e formatos JSON da CLI</b></summary>

#### `build` e `test`
- **Modo projeto** (havendo `build.zig`): `stdout` é sempre `{"project": "<pasta absoluta>", "diagnostics": [...]}` (mais `"cards"` quando a falha casa ficha, e `"warning"` quando aplicável).
- **Modo arquivo solto** (fora de projeto ou com `--single`): `stdout` é o array JSON de diagnósticos (vazio no sucesso).
- Cada diagnóstico traz `{"file", "line", "column", "message"}` e, omitidos quando vazios:
  - `detail`: saída do teste antes do stack trace (ex.: `expected 3, found 2` ou diff de `expectEqualStrings`), linha do alocador em vazamentos, linhas de `std.log.err`, ou testes não rodados após pânico — limitado a 2000 caracteres (`... [cortado]`);
  - `notes`: notas do compilador (`[{"file", "line", "column", "message"}]`) com caminhos absolutos.
- Erros sem `arquivo:linha:coluna` (símbolo indefinido no link, passo inexistente, comando de build falho) trazem o motivo em `message` e o contexto em `detail`, apontados para `1:1` do arquivo ou `build.zig`. Pânico dentro de `build.zig` e erros acusados dentro da `std` apontam para a linha do usuário.
- Em testes, cada problema vira um diagnóstico na ordem da saída, apontado para o primeiro frame fora da toolchain: falha (`teste 'NOME' falhou[: ERRO]`), vazamento (`teste 'NOME' vazou memória`), pânico/sinal (`teste 'NOME' derrubou o processo: ...`) e erro em log (`teste 'NOME' registrou erro no log`).
- `--timeout-ms N`: faixa `1–600000`. Ao estourar, a árvore de processos é morta e um diagnóstico de tempo limite é emitido (`exit 1`). Testes travados são nomeados (`teste 'NOME' travou: ...`); em projeto, cada teste recebe até 80% do limite.
- Limite de saída em disco: **16 MiB** (`stdout + stderr`); ao exceder, a árvore também é encerrada com diagnóstico.
- **Avisos de verificação vazia:**
  - `build` cujo passo padrão não compila nada sai com `0` e traz `"warning"` (ex.: biblioteca que só tem passo `test`).
  - `test` bem-sucedido sem rodar testes (nenhum coletado, todos pulados ou passo `test` vazio) avisa em `stderr` e em `"warning"` (no projeto na CLI, e também em arquivo solto no `zig_test` do MCP). Executores de teste customizados não recebem falso aviso.

- **Opções de compilação** (`build`, `test` e `run`): `--optimize debug|safe|fast|small`, `--target ALVO` e, em projeto, `-Dnome=valor`. `--step PASSO` vale no `build` e `--filter TEXTO` no `test` (em projeto vira `-Dtest-filter`, que o `build.zig` precisa declarar).
- **Arquivo fora do build:** ao pedir um `.zig` de um projeto que nenhum módulo compilado importa (ou que não está no módulo raiz de nenhum `addTest`), o sucesso traz `"warning"`: aquele arquivo não foi verificado.
- **Teto de 50 diagnósticos**, os primeiros de cada arquivo; o resto é contado em `stderr` (no MCP, em `"omitted"`).

#### `run`
- Reaproveita o mesmo fluxo de projeto/escolha de executável do `zig_run`.
- `--bin NOME` seleciona o binário quando o projeto gera vários em `<prefixo>/bin`.
- Em falha de compilação, imprime o mesmo JSON do `build` e sai com `1`.
- Com **Ctrl+C**, o programa tem até **10 s** para encerrar sozinho (mantendo seu código de saída); um segundo Ctrl+C ou o fim do prazo encerra imediatamente e remove a pasta temporária.

#### `search`
- `stdout`: `{"matches": [{"file", "line", "signature", "doc"}], "truncated", "cards", "suggestions"}` (até 50 ocorrências).
- Encontra `pub extern "c" fn`, `noinline` e `threadlocal`.
- Builtins (ex.: `@memcpy`) retornam assinatura e o primeiro parágrafo da referência da linguagem.
- Nome extinto com ficha preenche `cards`; sem ficha, `suggestions` traz até 10 nomes parecidos.
- Lista vazia é sucesso (`exit 0`). Nome qualificado sai com `2` indicando o comando `members`.

#### `members`
- Texto puro compacto, uma linha por membro (máx. 200 caracteres), agrupado em `campos:`, `funções:` e `tipos e constantes:`.
- Acima de **12 000 caracteres**, encurta por etapas até caber: (1) remove comentários mantendo `// descontinuado` e a frase original; (2) deixa só `// descontinuado`; (3) mantém assinaturas só em campos e funções comuns, listando nomes do restante; (4) lista só nomes por seção (sugerindo `--grep` / `filter`).
- Exige que `<tipo>` comece com `std` (aceita argumentos de tipo como `std.ArrayList(u8)` e `std.StringHashMap(usize)`).
- `--grep <termo>` filtra sem diferenciar maiúsculas; deixando 5 membros ou menos, mostra assinatura e documentação completas.
- Tipo inexistente sai com `1`, dizendo até onde o caminho existe, até 5 nomes parecidos e ficha de migração (se houver).

#### `scan`
- `stdout`: JSON compacto `{"files", "findings": [{"file", "line", "column", "name", "card", "suggestions"?}], "cards", "truncated"}` (linhas e colunas base 1, coluna em bytes; teto de 200 achados; cada ficha citada aparece uma vez em `cards`).
- Camadas de detecção: APIs removidas da `std` (ZLS), métodos antigos em valores pelo tipo de quem chama (ou nomes inconfundíveis não definidos no projeto), padrões simbólicos, builtins extintos ou com contagem antiga de argumentos, *clobbers* de `asm` em texto e tags antigas em `switch (@typeInfo(T))`.
- Em pastas, percorre todos os `.zig` sem seguir links simbólicos e ignora pastas iniciadas por `.`, `zig-out` e `zig-pkg`.
- Códigos: `0` sem achados, `1` com achados ou erro, `2` caminho inexistente, `37` sem ZLS.

#### `fmt`
- `stdout`: `{"changed", "diagnostics"}`. Erro de sintaxe sai com `1`, preserva o arquivo intacto e devolve diagnósticos localizados.

#### `langref` e `notes`
- Mesmo motor de busca em texto puro (teto de **9000 caracteres** + linha final com até **15** outros títulos).
- Casamento por palavra inteira sem diferenciar maiúsculas (recua para substring se nada casar).
- Ordem: título exato (até 6000 chars) → termo no título (até 2000 chars) → citações no corpo (trecho de até 700 chars). Nas notas, dentro de cada grupo, a versão mais nova aparece primeiro (`0.17.0` → `0.16.0` → `0.15.1`).
- Nenhum trecho também é sucesso (`exit 0`).

#### `cards`
- Sem opção: array JSON formatado com todas as 90 fichas (`[{"id", "before", "after", "explanation", "source"}]`).
- Com `--grep <termo>`: até 8 fichas inteiras que casam em `id`, `explanation` ou `before` (id exato traz só aquela), indicando quantas ficaram de fora.

#### `update`
- `stdout`: `{"current", "latest", "update_available", "target"}`.
- Com `--apply` bem-sucedido, acrescenta `{"applied": true, "installed", "sha256", "expired_cards", "check_errors"}`.
- A versão nova é instalada em `zig-<versão>` ao lado da atual (que não é tocada). Funciona mesmo entre discos diferentes (cópia provisória + rename).

</details>

## 🤖 Servidor MCP

```sh
anvil-zig mcp
```

Servidor **JSON-RPC 2.0** por `stdio`, uma mensagem por linha (`stdout` reservado ao protocolo).

- **Versões do protocolo:** `2025-11-25`, `2025-06-18`, `2025-03-26` e `2024-11-05` (pedida outra, responde com a mais nova).
- **Recursos do transporte:** `initialize`, `ping`, `tools/list`, `tools/call` e lotes JSON-RPC.
- **Robustez:** linha inválida (inclusive fora de UTF-8) devolve `-32700` e o servidor segue rodando; parâmetro fora do `inputSchema` é rejeitado com `-32602` listando os aceitos; `EOF` encerra com limpeza.
- **Chamadas em paralelo:** até 4 ferramentas ao mesmo tempo; `ping` responde durante uma compilação e `notifications/cancelled` encerra os processos da chamada, que fica sem resposta. As respostas podem sair fora da ordem dos pedidos. Se o cliente some, tudo é encerrado.
- **Respostas compactas:** todas as respostas JSON das ferramentas MCP são compactas (uma linha) para economizar tokens; na CLI seguem formatadas (exceto `scan`).
- **`instructions` no `initialize`:** guia curto (≤ 4000 caracteres) com o essencial das mudanças de API do Zig 0.17.1 e o fluxo recomendado (`zig_scan` → aplicar fichas → `zig_build`).

### Configuração em clientes MCP

Adicione ao `mcp_config.json` (Antigravity, Claude Code, SiliconFlower ou outro cliente MCP):

```json
{
  "mcpServers": {
    "anvil-zig": {
      "command": "/home/SEU_USUARIO/.local/bin/anvil-zig",
      "args": ["mcp"],
      "env": {
        "ANVIL_ZIG_HOME": "/caminho/para/toolchain"
      }
    }
  }
}
```

### Ferramentas expostas (15)

| Ferramenta | Parâmetros | Retorno |
|---|---|---|
| `zig_doctor` | — | Versões e caminhos do Zig e do ZLS. |
| `zig_build` | `file`, `single?`, `libc?`, `timeout_ms?`, `optimize?`, `target?`, `options?`, `step?` | Diagnósticos JSON; em projeto `{"project", "diagnostics"}` (com `"warning"` se o passo padrão não compila nada e `"cards"` quando casar ficha). |
| `zig_test` | `file`, `single?`, `libc?`, `timeout_ms?`, `optimize?`, `target?`, `options?`, `filter?` | Como `zig_build`, incluindo falhas de teste, `"output"` com o que os testes imprimiram e `"warning"` quando nenhum teste rodou (inclusive em arquivo solto). |
| `zig_fmt` | `file` | `{"changed", "diagnostics"}`; formata no lugar. |
| `zig_run` | `file`, `args?`, `stdin?`, `bin?`, `single?`, `libc?`, `timeout_ms?`, `optimize?`, `options?` | `{"exit_code", "timed_out", "stdout", "stderr", "diagnostics"}` + `"project"`, `"ran"`, `"signal"`, `"output_limit"`, `"cards"` quando aplicável. |
| `zig_search` | `name` | `{"matches", "truncated", "cards", "suggestions"}` da `lib/std` (ou assinatura + 1º parágrafo de *builtin*). Nome qualificado devolve `isError` sugerindo `zig_members`. |
| `zig_members` | `type`, `filter?`, `file?` | Campos, funções e tipos/constantes em texto puro compacto via ZLS (teto 12 000 chars com encurtamento em etapas). |
| `zig_scan` | `file` | JSON compacto `{"files", "findings", "cards", "truncated"}` (teto de 200 achados; achados não marcam `isError`). |
| `zig_langref` | `term` | Trechos do `doc/langref.html` (`h2`/`h3`/`h4`) em texto puro (teto 9000 chars + até 15 outras seções). |
| `zig_cards` | `term?` | Sem `term`: índice compacto (`id: explicação`). Com `term`: até 8 fichas inteiras em JSON compacto (id exato traz só aquela). |
| `zig_notes` | `term` | Trechos das notas oficiais (`0.17.0` → `0.15.1`) em texto puro (teto 9000 chars + até 15 outras seções). |
| `zig_hover` | `file`, `line`, `column` | Hover do ZLS (`line` e `column` base 1, coluna em bytes); sem símbolo, devolve a linha de código. |
| `zig_definition` | `file`, `line`, `column` | Onde o símbolo foi declarado: `{"file", "line", "column", "text"}`. |
| `zig_references` | `file`, `line`, `column` | Usos no projeto inteiro, cada um conferido pelo ZLS; `"unverified"` traz os que ele não resolveu e `"warning"` avisa se faltam usos porque o `build.zig` não carregou. |
| `zig_rename` | `file`, `line`, `column`, `new_name`, `apply?` | Renomeia os usos confirmados. Sem `apply`, só mostra as trocas. Se o `build.zig` não carregar e faltarem usos, ou se o nome novo colidir com outro (`zig ast-check`), o `apply` é recusado sem gravar nada e a prévia traz `"warning"`. |

<details>
<summary><b>🔬 Detalhes internos das ferramentas MCP</b></summary>

#### `zig_run`
- `stdin` é enviado via arquivo temporário (sem deadlock em pipe); sem ele, entrada vazia.
- Em projeto, após `zig build --prefix`, inspeciona `<prefixo>/bin`:
  - **1 executável:** roda direto na pasta do projeto (`"ran": "bin/<nome>"`);
  - **vários:** exige `"bin"` (sem ele ou nome inválido, devolve `isError` listando os disponíveis);
  - **nenhum:** cai para `zig build run` com `args` após `--` (`"ran": "zig build run"`).
- Processos que o programa deixa em segundo plano no mesmo grupo são encerrados quando ele termina.
- `timeout_ms`: padrão **7300 ms** (faixa `1–300000 ms`), válido apenas para a **execução** (a compilação usa o padrão adaptativo).
- Limites de saída: **16 MiB em disco** (`"output_limit": true`, válido também em `zig_build`/`zig_test`) e **32 KiB por fluxo na resposta** (primeiros 24 KiB + últimos 8 KiB cortados em fronteira UTF-8, com `[... N bytes omitidos ...]`).
- Morto por sinal: `exit_code: null` e `"signal"` (`SIGABRT`, `SIGSEGV`, `SIGILL`, `SIGFPE`, `SIGBUS`, `SIGKILL`, `SIGTERM`, `SIGPIPE` ou número).
- Falha de compilação: `exit_code: null`, `diagnostics`, `cards` (quando casar) e `stderr` vazio quando os erros já foram estruturados.
- `isError` marca erro de compilação, erro de `bin`, `exit_code != 0`, morte por sinal, timeout ou limite de saída.

#### `zig_hover` e `zig_members`
- Compartilham a mesma sessão LSP sobre stdio com o ZLS instalado, apontando `zig_exe_path` da toolchain e pedindo documentação em `plaintext` (orçamento de **60 s** por sessão).
- `zig_hover` recusa `line` ou `column` iguais a `0` com `-32602` e converte colunas em bytes para UTF-16 internamente.
- `zig_members` abre documentos apenas em memória (`didOpen`, nada gravado em disco), deduplica funções presentes nas consultas estática e de instância (mantendo a assinatura com `self`) e aplica encurtamento progressivo acima de 12 000 caracteres.

#### `zig_cards` e anexo automático
- No MCP, `zig_cards` sem `term` devolve o índice `id: explicação` (explicação limitada a 110 caracteres) para economizar contexto.
- Em `zig_build`, `zig_test` e `zig_run`, falhas que casam alguma ficha (ex.: `struct 'fs' has no member named 'cwd'`) anexam automaticamente `"cards": [...]` na resposta.

</details>

## 📇 Fichas de migração

O `anvil-zig` embute **90 fichas verificadas** para o Zig 0.17.1, cada uma contendo:

- `id`: identificador curto;
- `before`: trecho antigo que **falha** ao compilar no Zig 0.17.1;
- `after`: equivalente moderno que **compila** no Zig 0.17.1;
- `explanation`: resumo objetivo da mudança;
- `source`: origem (notas oficiais ou arquivo da `lib/std`).

Principais áreas cobertas:

| Categoria | Exemplos |
|---|---|
| **I/O & Writergate** | `std.Io`, `std.fs` → `std.Io.Dir`, `readAll`/`writeAll`, `readFileAlloc`, `std.Io.Reader`/`Writer` |
| **Processo & Sistema** | Argumentos de processo (`std.process.Init`), `Child`, `std.posix.open`/`write`, threads, `RwLock`, semáforos |
| **Memória & Estruturas** | Alocadores, `heap-page-size`, `MemoryPool`, `ArrayList`, `PriorityQueue`, `Deque`, listas intrusivas, `BitSet`/`EnumSet`, `ComptimeStringMap`, `fifo` |
| **Formatação, Matemática & Cripto** | `std.mem`/`std.fmt`, `math.max`/`min`, `mem.set`, `readIntBig`, `compress.flate`, `crypto.timing`, tempo (`Timestamp`) |
| **Linguagem & Metaprogramação** | `@Type`, `@typeInfo`, `@cImport`, argumentos de builtins, *clobbers* de `asm`, ponteiros de função, `std.meta`, `async`/`await`, `errdefer`, `void{}`, `packed union` |
| **Formatos & Build** | JSON/ZON, `build.zig`, `build.zon` |

Os dois lados de cada ficha são compilados de verdade em `cargo test` (até 4 compilações paralelas com `-fno-emit-bin`). Candidatas descartadas por ainda compilarem no Zig 0.17.1 estão documentadas em [`FICHAS-PENDENTES.md`](FICHAS-PENDENTES.md).

## ⚖️ Licença

Distribuído sob a licença **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. Veja o arquivo [`LICENSE`](LICENSE) para o texto completo.

- Dependências diretas (`serde`, `serde_json`) e transitivas usam licenças permissivas (`MIT`, `Apache-2.0`, `Unlicense`, `Unicode-3.0`), compatíveis com a GPLv3.
- A toolchain do Zig e do ZLS **não** é redistribuída neste repositório.

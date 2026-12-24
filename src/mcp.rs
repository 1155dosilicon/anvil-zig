//! Comando `mcp`: servidor MCP por stdio (JSON-RPC 2.0, uma mensagem por linha).
//!
//! Ferramentas expostas: `zig_doctor`, `zig_build`, `zig_test`, `zig_fmt`,
//! `zig_run`, `zig_search`, `zig_members`, `zig_scan`, `zig_langref`,
//! `zig_cards`, `zig_notes`, `zig_hover`, `zig_definition`, `zig_references` e
//! `zig_rename`, reaproveitando `doctor::inspect`,
//! `runner::{execute, fmt, run_exe}`, `search::search`, `lsp::{hover, members}`,
//! `langref::search` e `Toolchain`.
//! Cada `tools/call` roda em uma thread própria, até [`MAX_PARALLEL_CALLS`] ao
//! mesmo tempo: `ping` e cancelamento são atendidos durante uma compilação.
//! O stdout é reservado ao protocolo; nada mais é impresso lá.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::cards;
use crate::doctor::{self, DoctorError};
use crate::langref::{self, LangrefError};
use crate::lsp;
use crate::notes;
use crate::runner::{self, Mode, RunExeOptions, RunExeOutcome};
use crate::scan::{self, ScanError};
use crate::search::{self, SearchError};
use crate::toolchain::Toolchain;

/// Versões do protocolo MCP atendidas, da mais nova para a mais velha. Pedida
/// uma fora da lista, o servidor responde com a mais nova, como manda o MCP.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Tempo limite padrão da execução do programa em `zig_run` (ms).
const DEFAULT_TIMEOUT_MS: u64 = 7_300;
/// Teto do tempo limite aceito em `zig_run` (ms), para não travar o servidor.
const MAX_TIMEOUT_MS: u64 = 300_000;

/// Definições devolvidas em `tools/list`.
fn tool_definitions() -> Value {
    let file_schema = json!({
        "type": "object",
        "properties": {
            "file": {
                "type": "string",
                "description": "Caminho do arquivo .zig"
            }
        },
        "required": ["file"],
        "additionalProperties": false
    });
    let build_test_schema = json!({
        "type": "object",
        "properties": {
            "file": {
                "type": "string",
                "description": "Arquivo .zig, pasta do projeto ou build.zig. Dentro de um projeto (acha o build.zig subindo as pastas) usa zig build / zig build test; o JSON traz 'project' (pasta absoluta). Nada é criado na pasta do projeto."
            },
            "single": {
                "type": "boolean",
                "description": "true força compilar o arquivo solto (build-exe/test) mesmo dentro de um projeto."
            },
            "libc": {
                "type": "boolean",
                "description": "true liga o arquivo solto com a libc (-lc), para std.heap.c_allocator ou extern \"c\". Em projeto é erro: use .link_libc = true no build.zig."
            },
            "timeout_ms": {
                "type": "integer",
                "minimum": 1,
                "maximum": runner::MAX_BUILD_TIMEOUT_MS,
                "description": "Tempo limite da compilação em ms (faixa 1–600000). Se omitido, o padrão é adaptativo: 120000 com o cache global pronto (marcador por versão do Zig e modo arquivo/projeto) ou 600000 na primeira compilação com cache vazio. Ao estourar, mata a árvore de processos e devolve diagnóstico de tempo limite (avisando sobre a primeira vez quando o cache não está pronto). Em zig_test o teste travado é nomeado; em projeto, cada teste pode usar até 80% do limite."
            }
        },
        "required": ["file"],
        "additionalProperties": false
    });
    let mut build_schema = build_test_schema;
    let props = &mut build_schema["properties"];
    props["optimize"] = json!({
        "type": "string",
        "enum": runner::OPTIMIZE_MODES,
        "description": "Modo de otimização. Em projeto vira -Doptimize, que o build.zig precisa aceitar (b.standardOptimizeOption)."
    });
    props["target"] = json!({
        "type": "string",
        "description": "Alvo da compilação (ex.: x86_64-windows, aarch64-linux). Em projeto vira -Dtarget (b.standardTargetOptions)."
    });
    props["options"] = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": "Opções do build.zig, sem o -D: [\"nome=valor\", \"flag\"]. Só em projeto."
    });
    let mut test_schema = build_schema.clone();
    test_schema["properties"]["filter"] = json!({
        "type": "string",
        "description": "Só roda os testes cujo nome contém este texto. Em projeto vira -Dtest-filter, que o build.zig precisa declarar; sem isso a resposta ensina como."
    });
    build_schema["properties"]["step"] = json!({
        "type": "string",
        "description": "Passo do build.zig a executar no lugar do padrão. Só em projeto."
    });
    let mut position_schema = json!({
        "type": "object",
        "properties": {
            "file": { "type": "string", "description": "Caminho do arquivo .zig" },
            "line": { "type": "integer", "minimum": 1, "description": "Linha base 1." },
            "column": { "type": "integer", "minimum": 1, "description": "Coluna base 1, em bytes, como nos diagnósticos do Zig." }
        },
        "required": ["file", "line", "column"],
        "additionalProperties": false
    });
    let symbol_schema = position_schema.clone();
    position_schema["properties"]["new_name"] = json!({ "type": "string", "description": "Nome novo." });
    position_schema["properties"]["apply"] = json!({
        "type": "boolean",
        "description": "true grava as trocas nos arquivos; sem ele, só mostra o que mudaria."
    });
    position_schema["required"] = json!(["file", "line", "column", "new_name"]);
    let rename_schema = position_schema;
    json!([
        {
            "name": "zig_doctor",
            "description": "Verifica a toolchain e mostra versão e caminho do Zig e do ZLS.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "zig_build",
            "description": "Compila um arquivo .zig ou projeto (pasta/build.zig) e devolve diagnósticos JSON. Em projeto usa zig build e o JSON é um objeto {\"project\": pasta absoluta, \"diagnostics\": [...]} (vazio no sucesso; \"warning\" avisa quando o passo padrão não compila nada e o código não foi verificado); em arquivo solto é um array. \"warning\" também avisa quando o arquivo pedido não faz parte do que o build.zig compila. No máximo 50 diagnósticos; \"omitted\" conta o resto. Quando a falha casa uma API que mudou no Zig 0.17.1, acrescenta \"cards\" com fichas 'antes -> agora'. 'single' força arquivo solto; timeout_ms limita a compilação (padrão adaptativo: 120000 com cache pronto, 600000 na primeira vez).",
            "inputSchema": build_schema
        },
        {
            "name": "zig_test",
            "description": "Roda os testes de um arquivo .zig ou projeto (pasta/build.zig) e devolve diagnósticos JSON. Em projeto usa zig build test e o JSON é um objeto {\"project\": pasta absoluta, \"diagnostics\": [...]}; teste que falha vira diagnóstico com caminho absoluto. Em arquivo solto é um array. Sucesso sem nenhum teste rodado (nenhum coletado, todos pulados ou passo test vazio) ou com o arquivo pedido fora do passo test traz \"warning\" num objeto, também em arquivo solto. \"output\" traz o que os testes imprimiram. No máximo 50 diagnósticos; \"omitted\" conta o resto. Quando a falha casa uma API que mudou no Zig 0.17.1, acrescenta \"cards\". 'single' força arquivo solto; timeout_ms limita a compilação (padrão adaptativo: 120000 com cache pronto, 600000 na primeira vez).",
            "inputSchema": test_schema
        },
        {
            "name": "zig_fmt",
            "description": "Formata um arquivo .zig no lugar (`zig fmt`). Devolve JSON {\"changed\": bool, \"diagnostics\": [...]}: changed indica se o arquivo foi reescrito; erros de sintaxe viram diagnósticos.",
            "inputSchema": file_schema
        },
        {
            "name": "zig_run",
            "description": "Compila e executa um arquivo .zig ou projeto (pasta/build.zig), com argumentos ('args'), entrada ('stdin') e tempo limite. Em projeto, após zig build --prefix, roda direto o executável único de <prefixo>/bin (ou o escolhido em 'bin' quando há vários; sem nenhum, cai para zig build run) e devolve 'project' e 'ran'. Limite de saída: 16 MiB em disco ('output_limit': true) e 32 KiB por fluxo na resposta (24 KiB iniciais + 8 KiB finais). Morto por sinal traz 'signal'. Falha de compilação traz 'diagnostics', 'cards' (quando casar) e stderr vazio quando entendida.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "description": "Arquivo .zig, pasta do projeto ou build.zig a compilar e rodar."
                    },
                    "args": {
                        "type": "array",
                        "items": {
                            "type": "string"
                        },
                        "description": "Lista de argumentos passados ao programa."
                    },
                    "stdin": {
                        "type": "string",
                        "description": "Texto enviado na entrada padrão do programa (sem ele, entrada vazia)."
                    },
                    "optimize": {
                        "type": "string",
                        "enum": runner::OPTIMIZE_MODES,
                        "description": "Modo de otimização (em projeto, -Doptimize)."
                    },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Opções do build.zig, sem o -D: [\"nome=valor\", \"flag\"]. Só em projeto."
                    },
                    "bin": {
                        "type": "string",
                        "description": "Nome do executável a rodar em projeto com vários executáveis em <prefixo>/bin."
                    },
                    "single": {
                        "type": "boolean",
                        "description": "true força compilar e rodar o arquivo solto mesmo dentro de um projeto."
                    },
                    "libc": {
                        "type": "boolean",
                        "description": "true liga o arquivo solto com a libc (-lc), para std.heap.c_allocator ou extern \"c\". Em projeto é erro: use .link_libc = true no build.zig."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_TIMEOUT_MS,
                        "description": "Tempo limite da execução do programa em milissegundos (padrão 7300). A compilação usa o padrão adaptativo (120000 com cache pronto, 600000 na primeira vez). Ao estourar, mata a árvore de processos."
                    }
                },
                "required": ["file"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_search",
            "description": "Procura uma declaração pub pelo nome exato na biblioteca padrão do Zig instalado (lib/std). Devolve JSON {\"matches\": [{\"file\", \"line\", \"signature\", \"doc\"}], \"truncated\", \"cards\", \"suggestions\"}: até 50 ocorrências; doc é o comentário /// acima da declaração ou null. Builtin (@memcpy) devolve a assinatura e o primeiro parágrafo da referência da linguagem. Se o nome não existe mais (extinto), 'cards' traz a ficha de migração antes->agora; sem ficha, 'suggestions' traz até 10 nomes parecidos da lib/std. Para nomes qualificados (com ponto), use zig_members.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Nome exato da declaração (ex.: ArrayList). Identificador Zig simples, sem qualificação."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_members",
            "description": "Lista campos, funções e tipos/constantes de um tipo ou namespace: da biblioteca padrão ou, com 'file', do seu código (ex.: std.process.Init, std.Io.Dir, std.ArrayList(u8)) usando o ZLS. Saída em texto puro compacta (linhas de até 200 caracteres; acima de 12000 encurta por etapas: tira comentários, deixa assinatura só em campos e funções de uso comum e, por último, só os nomes por seção); com 'filter' que deixa 5 membros ou menos, mostra assinatura e documentação inteiras. Para tipo inexistente, informa até onde o caminho existe, nomes parecidos e ficha de migração.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "type": {
                        "type": "string",
                        "description": "Tipo ou namespace começando com 'std' (ex.: std.process.Init, std.Io.Dir, std.ArrayList(u8)). Com 'file', como escrito nesse arquivo (ex.: Ponto, util.Ponto)."
                    },
                    "file": {
                        "type": "string",
                        "description": "Opcional: arquivo .zig do seu código onde 'type' é resolvido."
                    },
                    "filter": {
                        "type": "string",
                        "description": "Filtro opcional aplicado ao nome do membro (sem diferenciar maiúsculas)."
                    }
                },
                "required": ["type"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_scan",
            "description": "Varre um arquivo .zig ou pasta inteira sem compilar e lista de uma vez APIs removidas e sintaxes antigas do Zig 0.17.1 (Camada 1 via ZLS + Camada 2 simbólica), inclusive métodos antigos em valores, como file.readAll(...). Devolve JSON compacto {\"files\", \"findings\": [{\"file\", \"line\", \"column\", \"name\", \"card\", \"suggestions\"?}], \"cards\", \"truncated\"} (teto de 200 achados; até 3 sugestões quando não há ficha). Achados não marcam isError.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "description": "Caminho do arquivo .zig ou pasta do projeto (ignora links, pastas iniciadas por ponto, zig-out e zig-pkg)."
                    }
                },
                "required": ["file"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_langref",
            "description": "Procura um termo na referência da linguagem Zig (doc/langref.html), dividida em seções e subseções (h2, h3 e h4). Casa por palavra inteira sem diferenciar maiúsculas (com recuo para pedaço de palavra se nada casar); ordena título igual (até 6000 chars), termo no título e citações no corpo (trecho de até 700 chars em fim de linha). Teto de 9000 caracteres e linha final com até 15 outras seções.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "term": {
                        "type": "string",
                        "description": "Termo a procurar (ex.: @splat, comptime, defer, error union)."
                    }
                },
                "required": ["term"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_cards",
            "description": "Fichas de migração 'antes -> agora' do Zig 0.17.1. Sem 'term', devolve o índice compacto em texto (uma linha 'id: explicação' por ficha). Com 'term', devolve até 8 fichas inteiras em JSON compacto (id exato traz só aquela; senão busca em id, explicação e before, sem diferenciar maiúsculas). Não precisa da toolchain.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "term": {
                        "type": "string",
                        "description": "Opcional: id exato da ficha ou termo de busca em id, explicação e before (sem diferenciar maiúsculas)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "zig_notes",
            "description": "Procura um termo nas notas de versão oficiais do Zig (0.17.0, 0.16.0 e 0.15.1). Casa por palavra inteira sem diferenciar maiúsculas (com recuo para pedaço de palavra se nada casar); ordena título igual, termo no título e citações no corpo, sempre da versão mais nova para a mais velha dentro de cada grupo. Teto de 9000 caracteres e linha final com até 15 outras seções. Não precisa da toolchain.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "term": {
                        "type": "string",
                        "description": "Termo a procurar (ex.: Io, Writergate, fingerprint, ArrayList)."
                    }
                },
                "required": ["term"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_hover",
            "description": "Hover do ZLS (LSP por stdio) sobre um arquivo .zig: assinatura e documentação do símbolo na posição. Linha e coluna contam de 1, com coluna em bytes, como nos diagnósticos do Zig (convertida para UTF-16 internamente). Sem símbolo na posição, devolve a linha de código correspondente.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "description": "Caminho do arquivo .zig"
                    },
                    "line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Linha base 1 (como nos diagnósticos do Zig)."
                    },
                    "column": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Coluna base 1, em bytes, como nos diagnósticos do Zig."
                    }
                },
                "required": ["file", "line", "column"],
                "additionalProperties": false
            }
        },
        {
            "name": "zig_definition",
            "description": "Onde o símbolo da posição foi declarado, atravessando módulos do build.zig e a std. Devolve JSON {\"file\", \"line\", \"column\", \"text\"}.",
            "inputSchema": symbol_schema
        },
        {
            "name": "zig_references",
            "description": "Usos de um símbolo no projeto inteiro, cada um conferido pelo ZLS (não é busca de texto). Devolve JSON {\"name\", \"definition\", \"references\": [{\"file\", \"line\", \"column\", \"text\"}]}; \"unverified\" lista ocorrências do nome que o ZLS não resolveu, para conferir à mão; \"warning\" avisa que o build.zig não carregou. Em arquivo solto, procura nele e no que ele importa.",
            "inputSchema": symbol_schema
        },
        {
            "name": "zig_rename",
            "description": "Renomeia um símbolo do seu código em todos os usos que zig_references confirma. Sem 'apply' só mostra as trocas. Não mexe nos \"unverified\". 'apply' é recusado, sem gravar nada, se o build.zig não carregar e faltarem usos ou se o nome novo colidir com outro; sem ele, o motivo vem em \"warning\". Depois de aplicar, rode zig_build e zig_test.",
            "inputSchema": rename_schema
        }
    ])
}

/// Fonte única das definições de ferramentas (reusada por `tools/list` e pela
/// validação de parâmetros em `call_tool`).
fn tools_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(tool_definitions)
}

/// Valida o nome da ferramenta e rejeita qualquer parâmetro ausente do
/// `inputSchema` dela, usando o próprio esquema como fonte única.
fn validate_tool_call(name: &str, args: &Value) -> Result<(), String> {
    let tools = tools_schema()
        .as_array()
        .ok_or_else(|| "Esquema de ferramentas inválido.".to_string())?;
    let tool = tools
        .iter()
        .find(|t| t["name"].as_str() == Some(name))
        .ok_or_else(|| format!("Ferramenta desconhecida: {name}"))?;
    let obj = args
        .as_object()
        .ok_or_else(|| "Parâmetro 'arguments' deve ser um objeto JSON.".to_string())?;
    let props = tool["inputSchema"]["properties"].as_object();
    for key in obj.keys() {
        let known = props.is_some_and(|p| p.contains_key(key));
        if !known {
            let accepted: Vec<&str> = props
                .map(|p| p.keys().map(String::as_str).collect())
                .unwrap_or_default();
            if accepted.is_empty() {
                return Err(format!(
                    "Parâmetro desconhecido '{key}' em {name}. Esta ferramenta não aceita parâmetros."
                ));
            }
            return Err(format!(
                "Parâmetro desconhecido '{key}' em {name}. Parâmetros aceitos: {}.",
                accepted.join(", ")
            ));
        }
    }
    Ok(())
}

fn result_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Resultado de `tools/call` no formato MCP (conteúdo textual + isError).
fn tool_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error
    })
}

/// Ferramenta `zig_doctor`: relatório da toolchain ou erro descritivo.
fn doctor_tool() -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match doctor::inspect(&tc) {
        Ok(infos) => tool_result(doctor::format_report(&infos), false),
        Err(DoctorError::Missing) => tool_result(
            tc.missing_report().unwrap_or_else(|| "Toolchain não encontrada.".into()),
            true,
        ),
        Err(DoctorError::Run { path, reason }) => {
            tool_result(format!("Falha ao executar {path}: {reason}"), true)
        }
    }
}

/// Guia curto devolvido no `initialize` (campo `instructions`): o que
/// derruba quem só conhece Zig antigo e qual ferramenta usar. O Claude Code
/// corta as instruções em 4096 caracteres (2048 nas versões antigas): o teto é
/// 4000, e o fluxo e as mudanças mais comuns vêm no começo. Conferido em teste.
pub const INSTRUCTIONS: &str = concat!(
    "anvil-zig: apoio a Zig 0.17.1 (migração de 0.14/0.15). Fluxo: zig_scan primeiro -> aplicar fichas -> zig_build -> zig_test.\n\n",
    "Mudanças críticas:\n",
    "- I/O reescrito (Writergate): std.io.getStdOut/bufferedWriter/bufferedReader/fixedBufferStream sumiram. Escreva via std.Io.File.stdout().writeStreamingAll(io,...) ou var fw = file.writer(io,&buf); fw.interface.print(...); fw.interface.flush(). Leitura: var fr = file.reader(io,&buf); fr.interface. NUNCA copie .interface para uma variável (quebra em execução): use &fw.interface (pub fn main(init: std.process.Init) !void; io = init.io).\n",
    "- std.fs.cwd() -> std.Io.Dir.cwd(); openFile/createFile/deleteFile/rename/stat/close exigem io; readFileAlloc(io,path,gpa,.limited(n)); readToEndAlloc -> fr.interface.allocRemaining(gpa,.limited(n)); makePath -> createDirPath.\n",
    "- GeneralPurposeAllocator/DebugAllocator -> std.heap.SafeAllocator (.init(std.heap.page_allocator,.{}), deinit devolve nº de vazamentos); main com std.process.Init já traz init.gpa.\n",
    "- argsAlloc -> init.minimal.args.toSlice(init.arena.allocator()); getenv -> init.environ_map.get. Thread.sleep -> std.Io.sleep(io,.fromSeconds(n),.awake); Mutex/Condition/Pool -> std.Io.*. Child.run -> std.process.run(gpa,io,...).\n",
    "- ArrayList é unmanaged: .empty + append(gpa,x). time.Timer/timestamp -> std.Io.Timestamp.now(io,.awake/.real). meta.Int -> @Int; @Type -> @Struct/@Enum/@Union/@Fn.\n",
    "- json.stringifyAlloc -> std.json.Stringify.valueAlloc; net.Address/tcpConnectToHost -> std.Io.net.IpAddress/connect.\n",
    "- build.zig: addExecutable sem root_source_file; use b.createModule(.{.root_source_file=...}) e .root_module. build.zig.zon exige .name (enum literal) e .fingerprint.\n",
    "- Métodos: file.readAll -> readPositionalAll(io,&buf,0); file.writeAll -> writeStreamingAll(io,x); dir.makeDir -> createDir(io,nome,.default_dir); no Reader, readByte -> takeByte, readUntilDelimiterOrEof -> takeDelimiter.\n",
    "- Linguagem: for (xs, 0..) |x, i|; usingnamespace e @cImport removidos; @intToEnum/@enumToInt -> @fromBackingInt/@backingInt (@enumFromInt/@intFromEnum obsoletos); .optimize = .debug/.safe/.fast/.small.\n\n",
    "Ferramentas:\n",
    "- zig_scan('file'): varre .zig/pasta SEM compilar e lista APIs removidas e sintaxes antigas com 'cards'.\n",
    "- zig_members('type','filter'?,'file'?): campos/funções de um tipo da std ou, com 'file', do seu código.\n",
    "- zig_build/zig_test('file','single'?,'timeout_ms'? máx 600000): .zig/build.zig/pasta; em projeto {'project','diagnostics'} (+'cards'); 'warning' = deu certo sem verificar o que você pediu; 'optimize'/'target'/'options' (-D); 'step' (build), 'filter' (test); 'single':true força solto; 'libc':true liga a libc (só solto).\n",
    "- zig_run('file','args'?,'stdin'?,'bin'?,'single'?,'libc'?,'timeout_ms'? 7300): roda .zig/projeto; saída até 32 KiB/fluxo; 'cards' se falhar.\n",
    "- zig_search('name') busca pub na lib/std. zig_cards('term'?) índice das fichas (ou até 8 inteiras com 'term'/id exato). zig_notes('term') notas 0.17.0-0.15.1. zig_langref('term') referência. zig_hover('file','line','column' base 1, col em bytes como nos diagnósticos do Zig) hover ZLS. zig_definition/zig_references/zig_rename: mesma posição, no projeto todo. zig_fmt formata no lugar. zig_doctor confere toolchain.\n\n",
    "Cache: $XDG_CACHE_HOME/anvil-zig (ou ANVIL_ZIG_CACHE_DIR); nada no projeto. Compilação: 120s/600s (1ª vez). Usa maior zig/zls (ANVIL_ZIG_VERSION fixa).",
);

/// Extrai o parâmetro obrigatório `file` dos argumentos da ferramenta.
fn file_arg(args: &Value) -> Result<&str, String> {
    args.get("file")
        .and_then(Value::as_str)
        .ok_or_else(|| "Parâmetro 'file' ausente ou inválido.".to_string())
}

/// Extrai o parâmetro obrigatório `type` de `zig_members`.
fn type_arg(args: &Value) -> Result<&str, String> {
    args.get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "Parâmetro 'type' ausente ou inválido.".to_string())
}

/// Extrai o parâmetro opcional `filter` de `zig_members`.
fn filter_arg(args: &Value) -> Result<Option<&str>, String> {
    match args.get("filter") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| "Parâmetro 'filter' deve ser string.".to_string()),
    }
}

/// Parâmetro `name` de `zig_search`: identificador Zig simples ou nome
/// qualificado (com ponto), tratado como `isError` com dica pronta de `zig_members`.
enum SearchName<'a> {
    Simple(&'a str),
    Qualified(&'a str),
}

fn search_name_arg(args: &Value) -> Result<SearchName<'_>, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "Parâmetro 'name' ausente ou inválido.".to_string())?;
    if name.contains('.') {
        return Ok(SearchName::Qualified(name));
    }
    if !search::is_simple_name(name) {
        return Err(format!("Parâmetro 'name' deve ser um identificador Zig simples: {name:?}"));
    }
    Ok(SearchName::Simple(name))
}

/// Extrai e valida o parâmetro obrigatório `term` de `zig_langref`
/// (texto não vazio).
fn term_arg(args: &Value) -> Result<&str, String> {
    let term = args
        .get("term")
        .and_then(Value::as_str)
        .ok_or_else(|| "Parâmetro 'term' ausente ou inválido.".to_string())?;
    if term.trim().is_empty() {
        return Err("Parâmetro 'term' não pode ser vazio.".to_string());
    }
    Ok(term)
}

/// Extrai e valida o parâmetro opcional `term` de `zig_cards`.
fn opt_term_arg(args: &Value) -> Result<Option<&str>, String> {
    match args.get("term") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "Parâmetro 'term' deve ser string.".to_string())?;
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed))
            }
        }
    }
}

/// Extrai e valida um parâmetro de posição (`line`/`column`) de `zig_hover`:
/// inteiro >= 1 que caiba em u32 (recusa 0 com mensagem clara).
fn position_arg(args: &Value, name: &str) -> Result<u32, String> {
    let n = args
        .get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            format!("Parâmetro '{name}' ausente ou inválido (esperado inteiro >= 1).")
        })?;
    if n == 0 {
        return Err(format!(
            "Parâmetro '{name}' deve ser >= 1 (linha e coluna contam de 1, como nos diagnósticos)."
        ));
    }
    u32::try_from(n).map_err(|_| format!("Parâmetro '{name}' grande demais."))
}

/// Valida `timeout_ms` (opcional): `None` se ausente; `Some(n)` com inteiro
/// em 1..=max. Usado por build/test, cujo padrão é adaptativo (definido no
/// runner conforme o cache está pronto), não um valor fixo aqui.
fn timeout_ms_opt(args: &Value, max: u64) -> Result<Option<u64>, String> {
    let value = match args.get("timeout_ms") {
        None => return Ok(None),
        Some(v) => v,
    };
    let n = value
        .as_u64()
        .ok_or_else(|| "Parâmetro 'timeout_ms' deve ser um inteiro positivo.".to_string())?;
    if n == 0 || n > max {
        return Err(format!("Parâmetro 'timeout_ms' fora do intervalo 1..={max}."));
    }
    Ok(Some(n))
}

/// Valida `timeout_ms` (opcional): inteiro em 1..=max, ou `default` se ausente.
fn timeout_ms_arg(args: &Value, default: u64, max: u64) -> Result<u64, String> {
    Ok(timeout_ms_opt(args, max)?.unwrap_or(default))
}

/// Valida um booleano opcional (`single`, `libc`); ausente vale `false`.
fn bool_arg(args: &Value, name: &str) -> Result<bool, String> {
    match args.get(name) {
        None => Ok(false),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("Parâmetro '{name}' deve ser booleano.")),
    }
}

/// Valida um texto opcional.
fn text_arg(args: &Value, name: &str) -> Result<Option<String>, String> {
    args.get(name)
        .map(|v| v.as_str().map(String::from).ok_or_else(|| format!("Parâmetro '{name}' deve ser texto.")))
        .transpose()
}

/// Opções repassadas ao Zig; cada ferramenta só aceita as do esquema dela.
fn flags_arg(args: &Value) -> Result<runner::BuildFlags, String> {
    Ok(runner::BuildFlags {
        optimize: text_arg(args, "optimize")?,
        target: text_arg(args, "target")?,
        defines: list_arg(args, "options")?,
        step: text_arg(args, "step")?,
        filter: text_arg(args, "filter")?,
    })
}

/// Valida uma lista de textos opcional; ausente vale lista vazia.
fn list_arg(args: &Value, name: &str) -> Result<Vec<String>, String> {
    let Some(value) = args.get(name) else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| format!("Parâmetro '{name}' deve ser uma lista de textos."))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| format!("Parâmetro '{name}' deve ser uma lista de textos."))?;
        out.push(s.to_string());
    }
    Ok(out)
}

/// Valida `stdin` (opcional): texto enviado na entrada padrão do programa.
fn stdin_arg(args: &Value) -> Result<Option<&str>, String> {
    match args.get("stdin") {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| "Parâmetro 'stdin' deve ser texto.".to_string()),
    }
}

/// Valida `bin` (opcional): nome do executável em projeto com vários binários.
fn bin_arg(args: &Value) -> Result<Option<&str>, String> {
    match args.get("bin") {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| "Parâmetro 'bin' deve ser texto.".to_string()),
    }
}

/// Acrescenta `diagnostics`, `project` (quando houver) e `cards` (quando a
/// falha casa uma ficha) ao objeto JSON. Usado por `zig_build`, `zig_test` e
/// pela falha de compilação do `zig_run`.
fn attach_compile_outcome(payload: &mut Value, outcome: &runner::RunOutcome) {
    payload["diagnostics"] = json!(outcome.diagnostics);
    if let Some(proj) = &outcome.project {
        payload["project"] = json!(proj);
    }
    if let Some(warning) = outcome.warning {
        payload["warning"] = json!(warning);
    }
    if outcome.omitted > 0 {
        payload["omitted"] = json!(outcome.omitted);
    }
    if !outcome.success {
        let matched = cards::matching_cards(&outcome.diagnostics);
        if !matched.is_empty() {
            payload["cards"] = json!(matched);
        }
    }
}

/// Ferramentas `zig_build` / `zig_test`: diagnósticos como JSON no texto.
/// No modo projeto o JSON é sempre um objeto com `project` (pasta absoluta)
/// e `diagnostics`; quando a falha casa uma ficha, traz também `cards`.
/// No modo arquivo solto mantém o array (ou objeto com `cards`).
fn run_tool(mode: Mode, file: &str, opts: runner::Options) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match runner::execute(mode, &tc, file, opts) {
        Ok(outcome) => {
            let mut obj = json!({});
            attach_compile_outcome(&mut obj, &outcome);
            if mode == Mode::Test && outcome.success {
                if let Some(text) = runner::test_output(&outcome.stderr) {
                    obj["output"] = json!(text);
                }
            }
            let payload = if obj.as_object().is_some_and(|m| m.len() == 1) {
                obj["diagnostics"].take()
            } else {
                obj
            };
            match serde_json::to_string(&payload) {
                Ok(json) => tool_result(json, !outcome.success),
                Err(e) => tool_result(format!("Falha ao serializar diagnósticos: {e}"), true),
            }
        }
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Ferramenta `zig_fmt`: {changed, diagnostics} como texto JSON.
fn fmt_tool(file: &str) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match runner::fmt(&tc, file) {
        Ok(outcome) => {
            let payload = json!({
                "changed": outcome.changed,
                "diagnostics": outcome.diagnostics,
            });
            match serde_json::to_string(&payload) {
                Ok(text) => tool_result(text, !outcome.success),
                Err(e) => tool_result(format!("Falha ao serializar resultado: {e}"), true),
            }
        }
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Ferramenta `zig_run`: saída capturada como texto JSON; isError marca
/// erro de compilação, erro de escolha de binário, exit code != 0, sinal,
/// tempo limite ou limite de saída. No modo projeto acrescenta `project` e `ran`.
fn run_exe_tool(file: &str, opts: RunExeOptions<'_>) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match runner::run_exe(&tc, file, opts) {
        Ok(RunExeOutcome::CompileFailed(outcome)) => {
            let stderr = if outcome.diagnostics_parsed {
                String::new()
            } else {
                runner::truncate_stream_text(&outcome.stderr)
            };
            let mut payload = json!({
                "exit_code": Value::Null,
                "timed_out": outcome.timed_out,
                "stdout": "",
                "stderr": stderr,
            });
            if outcome.output_limit {
                payload["output_limit"] = json!(true);
            }
            attach_compile_outcome(&mut payload, &outcome);
            match serde_json::to_string(&payload) {
                Ok(text) => tool_result(text, true),
                Err(e) => tool_result(format!("Falha ao serializar diagnósticos: {e}"), true),
            }
        }
        Ok(RunExeOutcome::BinError(err)) => {
            tool_result(err.format_message("o parâmetro 'bin'"), true)
        }
        Ok(RunExeOutcome::Executed { report, project, ran }) => {
            let is_error =
                report.timed_out || report.output_limit || report.exit_code != Some(0);
            let mut payload = json!({
                "exit_code": report.exit_code,
                "timed_out": report.timed_out,
                "stdout": report.stdout,
                "stderr": report.stderr,
                "diagnostics": [],
            });
            if let Some(sig) = &report.signal {
                payload["signal"] = json!(sig);
            }
            if report.output_limit {
                payload["output_limit"] = json!(true);
            }
            if let Some(proj) = &project {
                payload["project"] = json!(proj);
            }
            if let Some(ran) = &ran {
                payload["ran"] = json!(ran);
            }
            match serde_json::to_string(&payload) {
                Ok(text) => tool_result(text, is_error),
                Err(e) => tool_result(format!("Falha ao serializar resultado: {e}"), true),
            }
        }
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Ferramenta `zig_search`: ocorrências na lib/std como texto JSON;
/// nome extinto devolve a ficha correspondente, sem ficha devolve nomes
/// parecidos. Lista vazia não é erro; toolchain ou lib/std ausentes são.
fn search_tool(name: &str) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match search::search(&tc, name) {
        Ok(outcome) => {
            let payload = json!({
                "matches": outcome.matches,
                "truncated": outcome.truncated,
                "cards": outcome.cards,
                "suggestions": outcome.suggestions,
            });
            match serde_json::to_string(&payload) {
                Ok(text) => tool_result(text, false),
                Err(e) => tool_result(format!("Falha ao serializar resultado: {e}"), true),
            }
        }
        Err(SearchError::StdLibNotFound(path)) => tool_result(
            format!("Biblioteca padrão não encontrada em {path}."),
            true,
        ),
        Err(SearchError::Io(msg)) => tool_result(msg, true),
    }
}

/// Ferramenta `zig_langref`: trechos da referência da linguagem em texto
/// puro. Nenhum trecho não é erro; toolchain ou doc ausentes são.
fn langref_tool(term: &str) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match langref::search(&tc, term) {
        Ok(outcome) => tool_result(langref::format_outcome(term, &outcome), false),
        Err(LangrefError::DocNotFound(path)) => tool_result(
            format!("Referência da linguagem não encontrada em {path}."),
            true,
        ),
        Err(LangrefError::Io(msg)) => tool_result(msg, true),
    }
}

/// Ferramenta `zig_cards`: sem `term` devolve o índice compacto em texto;
/// com `term` devolve até 8 fichas inteiras em JSON compacto.
/// Dados estáticos: não precisa da toolchain.
fn cards_tool(term: Option<&str>) -> Value {
    match term {
        None => tool_result(cards::format_index(), false),
        Some(t) => match cards::format_filtered(t, false) {
            Ok(text) => tool_result(text, false),
            Err(e) => tool_result(e, true),
        },
    }
}

/// Ferramenta `zig_notes`: trechos das notas de versão em texto puro,
/// cada um com a versão de origem. Nenhum trecho não é erro; as notas são
/// embutidas, então não precisa da toolchain.
fn notes_tool(term: &str) -> Value {
    let outcome = notes::find_term(term);
    tool_result(langref::format_outcome(term, &outcome), false)
}

/// Ferramenta `zig_members`: membros de um tipo/namespace da std via ZLS.
fn members_tool(type_name: &str, filter: Option<&str>, file: Option<&str>) -> Value {
    let valid = if file.is_some() { lsp::validate_expr(type_name) } else { lsp::validate_type(type_name) };
    if let Err(e) = valid {
        return tool_result(e.to_string(), true);
    }
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    let found = match file {
        Some(f) => lsp::members_in_file(&tc, f, type_name, filter),
        None => lsp::members(&tc, type_name, filter),
    };
    match found {
        Ok(text) => tool_result(text, false),
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Ferramenta `zig_scan`: varredura estática sem compilar. Achados não marcam
/// `isError`; apenas arquivo inexistente, toolchain ausente ou erro de I/O/LSP.
fn scan_tool(file: &str) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match scan::scan_path(&tc, file) {
        Ok(report) => match serde_json::to_string(&report) {
            Ok(text) => tool_result(text, false),
            Err(e) => tool_result(format!("Falha ao serializar resultado: {e}"), true),
        },
        Err(ScanError::NotFound(p)) => tool_result(format!("Arquivo ou pasta não encontrado: {p}"), true),
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Ferramenta `zig_hover`: texto do hover do ZLS na posição dada.
fn hover_tool(file: &str, line: u32, column: u32) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match lsp::hover(&tc, file, line, column) {
        Ok(text) => tool_result(text, false),
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Resultado de uma consulta ao ZLS como texto JSON.
fn lsp_json<T: serde::Serialize>(run: impl FnOnce(&Toolchain) -> Result<T, lsp::LspError>) -> Value {
    let tc = Toolchain::from_env();
    if let Some(msg) = tc.missing_report() {
        return tool_result(msg, true);
    }
    match run(&tc) {
        Ok(found) => match serde_json::to_string(&found) {
            Ok(text) => tool_result(text, false),
            Err(e) => tool_result(format!("Falha ao serializar resultado: {e}"), true),
        },
        Err(e) => tool_result(e.to_string(), true),
    }
}

/// Despacha `tools/call`. `Err` vira erro de protocolo -32602 (params inválidos).
fn call_tool(params: &Value) -> Result<Value, String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "Parâmetro 'name' ausente ou inválido.".to_string())?;
    let mut args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    validate_tool_call(name, &args)?;
    // `null` em parâmetro opcional vale como ausente.
    if let Some(map) = args.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }
    match name {
        "zig_doctor" => Ok(doctor_tool()),
        "zig_build" | "zig_test" => {
            let mode = if name == "zig_build" { Mode::Build } else { Mode::Test };
            let file = file_arg(&args)?;
            let single = bool_arg(&args, "single")?;
            let libc = bool_arg(&args, "libc")?;
            let ms = timeout_ms_opt(&args, runner::MAX_BUILD_TIMEOUT_MS)?;
            let opts = runner::Options { single, libc, timeout: ms.map(Duration::from_millis), flags: flags_arg(&args)? };
            Ok(run_tool(mode, file, opts))
        }
        "zig_fmt" => Ok(fmt_tool(file_arg(&args)?)),
        "zig_run" => {
            let file = file_arg(&args)?;
            let single = bool_arg(&args, "single")?;
            let libc = bool_arg(&args, "libc")?;
            let ms = timeout_ms_arg(&args, DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS)?;
            let bin = bin_arg(&args)?;
            let prog_args = list_arg(&args, "args")?;
            let stdin = stdin_arg(&args)?;
            let opts = RunExeOptions {
                timeout: Duration::from_millis(ms),
                single,
                libc,
                bin,
                args: &prog_args,
                stdin,
                flags: flags_arg(&args)?,
            };
            Ok(run_exe_tool(file, opts))
        }
        "zig_search" => match search_name_arg(&args)? {
            SearchName::Simple(name) => Ok(search_tool(name)),
            SearchName::Qualified(raw) => {
                let msg = search::qualified_search_hint(raw, true).unwrap_or_else(|| {
                    "zig_search aceita apenas nome simples (sem ponto). Para ver membros de um tipo, use zig_members com type=\"std....\"."
                        .into()
                });
                Ok(tool_result(msg, true))
            }
        },
        "zig_members" => {
            let ty = type_arg(&args)?;
            let filter = filter_arg(&args)?;
            Ok(members_tool(ty, filter, text_arg(&args, "file")?.as_deref()))
        }
        "zig_scan" => Ok(scan_tool(file_arg(&args)?)),
        "zig_langref" => Ok(langref_tool(term_arg(&args)?)),
        "zig_cards" => Ok(cards_tool(opt_term_arg(&args)?)),
        "zig_notes" => Ok(notes_tool(term_arg(&args)?)),
        "zig_hover" => {
            let file = file_arg(&args)?;
            let line = position_arg(&args, "line")?;
            let column = position_arg(&args, "column")?;
            Ok(hover_tool(file, line, column))
        }
        "zig_definition" | "zig_references" | "zig_rename" => {
            let file = file_arg(&args)?;
            let line = position_arg(&args, "line")?;
            let column = position_arg(&args, "column")?;
            Ok(match name {
                "zig_definition" => lsp_json(|tc| lsp::definition(tc, file, line, column)),
                "zig_references" => lsp_json(|tc| lsp::references(tc, file, line, column)),
                _ => {
                    let new = text_arg(&args, "new_name")?
                        .ok_or_else(|| "Parâmetro 'new_name' ausente ou inválido.".to_string())?;
                    let apply = bool_arg(&args, "apply")?;
                    lsp_json(|tc| lsp::rename(tc, file, line, column, &new, apply))
                }
            })
        }
        other => Err(format!("Ferramenta desconhecida: {other}")),
    }
}

/// Tratamento de uma mensagem JSON-RPC. `None` = nenhuma resposta
/// (notificações nunca recebem resposta).
fn handle_message(msg: &Value) -> Option<Value> {
    let obj = match msg.as_object() {
        Some(obj) => obj,
        None => {
            return Some(error_response(
                Value::Null,
                -32600,
                "Requisição inválida: esperava um objeto JSON-RPC.",
            ));
        }
    };
    let id = obj.get("id").cloned();
    let method = match obj.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => {
            return id.map(|id| {
                error_response(id, -32600, "Requisição inválida: campo 'method' ausente.")
            });
        }
    };
    // Sem id é notificação (ex.: notifications/initialized): sem resposta.
    let id = id?;
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Some(result_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "anvil-zig", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS
                }),
            ))
        }
        "ping" => Some(result_response(id, json!({}))),
        "tools/list" => Some(result_response(id, json!({"tools": tools_schema()}))),
        "tools/call" => Some(match call_tool(&params) {
            Ok(result) => result_response(id, result),
            Err(msg) => error_response(id, -32602, &msg),
        }),
        other => Some(error_response(id, -32601, &format!("Método desconhecido: {other}"))),
    }
}

/// Tratamento de uma linha do stdin: parse + despacho, resposta em uma linha.
/// Uma lista é um lote JSON-RPC: as respostas voltam juntas, em uma lista.
fn handle_line(line: &[u8]) -> Option<String> {
    match serde_json::from_slice::<Value>(line) {
        Ok(Value::Array(batch)) if !batch.is_empty() => {
            let responses: Vec<Value> = batch.iter().filter_map(handle_message).collect();
            (!responses.is_empty()).then(|| Value::Array(responses).to_string())
        }
        Ok(msg) => handle_message(&msg).map(|v| v.to_string()),
        Err(e) => Some(
            error_response(Value::Null, -32700, &format!("JSON inválido: {e}")).to_string(),
        ),
    }
}

/// Chamadas de ferramenta ao mesmo tempo; as outras esperam a vez. Compilar é
/// pesado, e o Zig já usa vários núcleos.
const MAX_PARALLEL_CALLS: usize = 4;

/// Estado dividido entre a leitura do stdin e as chamadas em andamento.
#[derive(Default)]
struct Calls {
    /// Sinal de cancelamento de cada chamada, pelo `id` do pedido.
    pending: Mutex<HashMap<String, Arc<AtomicBool>>>,
    running: AtomicUsize,
}

impl Calls {
    fn cancel(&self, id: &Value) {
        if let Some(flag) = lock(&self.pending).get(&id.to_string()) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn cancel_all(&self) {
        lock(&self.pending).values().for_each(|f| f.store(true, Ordering::SeqCst));
    }

    /// Espera a vez; `false` se a chamada foi cancelada antes.
    fn enter(&self, cancelled: &AtomicBool) -> bool {
        loop {
            if cancelled.load(Ordering::SeqCst) {
                return false;
            }
            let free = |n: usize| (n < MAX_PARALLEL_CALLS).then_some(n + 1);
            if self.running.try_update(Ordering::SeqCst, Ordering::SeqCst, free).is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Escreve uma resposta inteira por vez. `false` se o cliente fechou a saída.
fn write_line(text: &str) -> bool {
    let mut out = io::stdout().lock();
    writeln!(out, "{text}").and_then(|()| out.flush()).is_ok()
}

/// O cliente fechou a ponta de leitura do nosso stdout.
fn client_gone() -> bool {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, count: std::ffi::c_ulong, timeout: i32) -> i32;
    }
    const POLLERR: i16 = 8;
    let mut fd = PollFd { fd: 1, events: 0, revents: 0 };
    unsafe { poll(&mut fd, 1, 0) > 0 && fd.revents & POLLERR != 0 }
}

/// Roda um pedido em uma thread e escreve a resposta, a menos que seja
/// cancelado no caminho (o MCP pede que não haja resposta).
fn spawn_call(calls: &Arc<Calls>, id: Option<Value>, line: Vec<u8>) -> std::thread::JoinHandle<()> {
    let calls = Arc::clone(calls);
    let key = id.as_ref().map(Value::to_string);
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(key) = &key {
        lock(&calls.pending).insert(key.clone(), Arc::clone(&cancelled));
    }
    std::thread::spawn(move || {
        if calls.enter(&cancelled) {
            let run = || runner::with_cancel(Arc::clone(&cancelled), || handle_line(&line));
            let resp = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
                let id = id.unwrap_or(Value::Null);
                Some(error_response(id, -32603, "Erro interno do anvil-zig.").to_string())
            });
            calls.running.fetch_sub(1, Ordering::SeqCst);
            if let Some(resp) = resp.filter(|_| !cancelled.load(Ordering::SeqCst)) {
                if !write_line(&resp) {
                    calls.cancel_all();
                }
            }
        }
        if let Some(key) = &key {
            lock(&calls.pending).remove(key);
        }
    })
}

/// Ponto de entrada do comando `mcp`: lê linhas do stdin até EOF e então
/// espera as chamadas em andamento, se ainda houver quem leia as respostas.
pub fn serve() -> ExitCode {
    let calls = Arc::new(Calls::default());
    let mut threads = Vec::new();
    // Lê bytes, não texto: uma linha que não é UTF-8 vira erro de JSON na
    // resposta em vez de derrubar o servidor.
    for line in io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        if line.trim_ascii().is_empty() {
            continue;
        }
        let msg = serde_json::from_slice::<Value>(&line).unwrap_or_default();
        let method = msg.get("method").and_then(Value::as_str);
        if method == Some("notifications/cancelled") {
            calls.cancel(&msg["params"]["requestId"]);
        } else if method == Some("tools/call") || msg.is_array() {
            threads.retain(|t: &std::thread::JoinHandle<()>| !t.is_finished());
            threads.push(spawn_call(&calls, msg.get("id").cloned(), line));
        } else if let Some(resp) = handle_line(&line) {
            if !write_line(&resp) {
                break;
            }
        }
    }
    while threads.iter().any(|t| !t.is_finished()) {
        if client_gone() {
            calls.cancel_all();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(line: &str) -> Option<Value> {
        handle_line(line.as_bytes()).map(|s| serde_json::from_str(&s).unwrap())
    }

    #[test]
    fn initialize_returns_server_info_and_capabilities() {
        let req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"teste","version":"0"}}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(resp["result"]["serverInfo"]["name"], "anvil-zig");
        assert!(resp["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn tools_list_traz_as_quinze_ferramentas_com_esquemas() {
        let req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let resp = handle(req).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec!["zig_doctor", "zig_build", "zig_test", "zig_fmt", "zig_run", "zig_search", "zig_members", "zig_scan", "zig_langref", "zig_cards", "zig_notes", "zig_hover", "zig_definition", "zig_references", "zig_rename"]
        );
        for t in tools {
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        let build = &tools[1];
        assert_eq!(build["inputSchema"]["required"][0], "file");
        assert_eq!(build["inputSchema"]["properties"]["file"]["type"], "string");
        let run = &tools[4]["inputSchema"];
        assert_eq!(run["required"], json!(["file"]));
        assert_eq!(run["properties"]["timeout_ms"]["type"], "integer");
        assert_eq!(run["properties"]["timeout_ms"]["maximum"], json!(MAX_TIMEOUT_MS));
        assert_eq!(run["properties"]["args"]["type"], "array");
        assert_eq!(run["properties"]["args"]["items"]["type"], "string");
        assert_eq!(run["properties"]["stdin"]["type"], "string");
        assert_eq!(run["properties"]["bin"]["type"], "string");
        let search = &tools[5]["inputSchema"];
        assert_eq!(search["required"], json!(["name"]));
        assert_eq!(search["properties"]["name"]["type"], "string");
        let members = &tools[6]["inputSchema"];
        assert_eq!(members["required"], json!(["type"]));
        assert_eq!(members["properties"]["type"]["type"], "string");
        assert_eq!(members["properties"]["filter"]["type"], "string");
        let scan = &tools[7]["inputSchema"];
        assert_eq!(scan["required"], json!(["file"]));
        assert_eq!(scan["properties"]["file"]["type"], "string");
        let langref = &tools[8]["inputSchema"];
        assert_eq!(langref["required"], json!(["term"]));
        assert_eq!(langref["properties"]["term"]["type"], "string");
        let cards = &tools[9]["inputSchema"];
        assert!(cards.get("required").is_none());
        assert_eq!(cards["properties"]["term"]["type"], "string");
        let hover = &tools[11]["inputSchema"];
        assert_eq!(hover["properties"]["line"]["minimum"], json!(1));
        assert_eq!(hover["properties"]["column"]["minimum"], json!(1));
    }

    #[test]
    fn term_arg_exige_texto_nao_vazio() {
        assert_eq!(term_arg(&json!({"term": "comptime"})).unwrap(), "comptime");
        assert_eq!(term_arg(&json!({"term": "error union"})).unwrap(), "error union");
        assert!(term_arg(&json!({})).is_err());
        assert!(term_arg(&json!({"term": 42})).is_err());
        assert!(term_arg(&json!({"term": "   "})).is_err());
    }

    #[test]
    fn position_arg_exige_inteiro_positivo_base_1() {
        assert_eq!(position_arg(&json!({"line": 1}), "line").unwrap(), 1);
        assert_eq!(position_arg(&json!({"column": 7}), "column").unwrap(), 7);
        let err_zero = position_arg(&json!({"line": 0}), "line").unwrap_err();
        assert!(err_zero.contains(">= 1"), "{err_zero}");
        assert!(position_arg(&json!({"column": 0}), "column").is_err());
        assert!(position_arg(&json!({}), "line").is_err());
        assert!(position_arg(&json!({"line": -1}), "line").is_err());
        assert!(position_arg(&json!({"line": 1.5}), "line").is_err());
        assert!(position_arg(&json!({"line": "2"}), "line").is_err());
        assert!(position_arg(&json!({"line": u64::MAX}), "line").is_err());
    }

    #[test]
    fn timeout_padrao_e_7300_ms() {
        assert_eq!(DEFAULT_TIMEOUT_MS, 7_300);
    }

    #[test]
    fn notifications_get_no_response() {
        let req = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert!(handle(req).is_none());
    }

    #[test]
    fn unknown_method_returns_32601() {
        let req = r#"{"jsonrpc":"2.0","id":9,"method":"nao/existe"}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert_eq!(resp["id"], 9);
    }

    #[test]
    fn invalid_json_returns_32700_with_null_id() {
        let resp = handle("isso não é JSON").unwrap();
        assert_eq!(resp["error"]["code"], -32700);
        assert!(resp["id"].is_null());
    }

    #[test]
    fn non_object_returns_32600() {
        let resp = handle("42").unwrap();
        assert_eq!(resp["error"]["code"], -32600);
        // Lista é um lote: um erro por item, como manda o JSON-RPC.
        let resp = handle("[1,2,3]").unwrap();
        assert_eq!(resp.as_array().map(Vec::len), Some(3));
        assert_eq!(resp[0]["error"]["code"], -32600);
    }

    #[test]
    fn tools_call_unknown_tool_returns_32602() {
        let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nao_existe","arguments":{}}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_without_file_returns_32602() {
        let req = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"zig_build","arguments":{}}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_zig_fmt_without_file_returns_32602() {
        let req = r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"zig_fmt","arguments":{}}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_zig_run_without_file_returns_32602() {
        let req = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"zig_run","arguments":{}}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
    }

    #[test]
    fn zig_run_invalid_timeout_returns_32602() {
        for bad in [json!(0), json!(-1), json!("abc"), json!(MAX_TIMEOUT_MS + 1)] {
            let req = json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {"name": "zig_run", "arguments": {"file": "x.zig", "timeout_ms": bad}}
            });
            let resp = handle(&req.to_string()).unwrap();
            assert_eq!(resp["error"]["code"], -32602, "timeout_ms={bad}");
            assert!(
                resp["error"]["message"].as_str().unwrap().contains("timeout_ms"),
                "{}",
                resp["error"]["message"]
            );
        }
    }

    #[test]
    fn instructions_cabem_no_limite_do_cliente_e_guiam_a_migracao() {
        let len = INSTRUCTIONS.chars().count();
        assert!(len <= 4000, "instructions com {len} caracteres (teto 4000)");
        // Cliente antigo corta em 2048: o essencial precisa vir antes.
        let inicio: String = INSTRUCTIONS.chars().take(2000).collect();
        for essencial in ["Fluxo: zig_scan", "init.gpa", "init.io", "std.Io.Dir.cwd()", "readToEndAlloc", "ArrayList", "build.zig"] {
            assert!(inicio.contains(essencial), "fora do começo: {essencial}");
        }
        assert!(len > 500, "guia curto demais: {len}");
        for tool in [
            "zig_doctor", "zig_build", "zig_test", "zig_fmt", "zig_run",
            "zig_search", "zig_members", "zig_scan", "zig_langref", "zig_cards", "zig_notes", "zig_hover",
            "zig_definition", "zig_references", "zig_rename",
        ] {
            assert!(INSTRUCTIONS.contains(tool), "falta citar {tool}");
        }
        assert!(INSTRUCTIONS.contains("zig_scan primeiro"));
        // Os tropeços centrais da migração estão no guia, com os campos corretos do 0.17.1.
        assert!(INSTRUCTIONS.contains("Writergate"));
        // Copiar a interface compila e quebra em execução: o guia não pode ensinar isso.
        assert!(!INSTRUCTIONS.contains("writer(io,&buf).interface"));
        assert!(!INSTRUCTIONS.contains("reader(io,&buf).interface"));
        assert!(INSTRUCTIONS.contains("SafeAllocator"));
        assert!(INSTRUCTIONS.contains("fingerprint"));
        assert!(INSTRUCTIONS.contains("@Type"));
        assert!(INSTRUCTIONS.contains("init.minimal.args"));
        assert!(INSTRUCTIONS.contains("init.environ_map"));
        assert!(!INSTRUCTIONS.contains("init.args"));
        assert!(!INSTRUCTIONS.contains("init.environ."));
        // O initialize devolve exatamente o guia.
        let req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["result"]["instructions"], INSTRUCTIONS);
    }

    #[test]
    fn tools_call_zig_search_sem_name_ou_invalido_retorna_32602() {
        for args in [json!({}), json!({"name": ""}), json!({"name": "1x"}), json!({"name": 42})] {
            let req = json!({
                "jsonrpc": "2.0", "id": 8, "method": "tools/call",
                "params": {"name": "zig_search", "arguments": args}
            });
            let resp = handle(&req.to_string()).unwrap();
            assert_eq!(resp["error"]["code"], -32602, "args={args}");
            assert!(resp["error"]["message"].as_str().unwrap().contains("name"));
        }
    }

    #[test]
    fn tools_call_zig_search_qualificado_vira_is_error_com_chamada_zig_members() {
        let req = json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": {"name": "zig_search", "arguments": {"name": "std.Io.Dir.openFile"}}
        });
        let resp = handle(&req.to_string()).unwrap();
        assert!(resp.get("error").is_none(), "não deveria ser erro de protocolo: {resp}");
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("zig_members"), "{text}");
        assert!(text.contains("type=\"std.Io.Dir\""), "{text}");
        assert!(text.contains("filter=\"openFile\""), "{text}");
    }

    #[test]
    fn search_name_arg_aceita_identificadores_e_qualificados() {
        assert!(matches!(search_name_arg(&json!({"name": "ArrayList"})), Ok(SearchName::Simple("ArrayList"))));
        assert!(matches!(search_name_arg(&json!({"name": "_foo9"})), Ok(SearchName::Simple("_foo9"))));
        assert!(matches!(search_name_arg(&json!({"name": "std.Io.Dir"})), Ok(SearchName::Qualified("std.Io.Dir"))));
        assert!(search_name_arg(&json!({"name": "a-b"})).is_err());
        assert!(search_name_arg(&json!({})).is_err());
    }

    #[test]
    fn tools_call_zig_members_parametros_invalidos_retornam_32602() {
        for args in [json!({}), json!({"type": 42}), json!({"type": "std.Io.Dir", "filter": 7})] {
            let req = json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": {"name": "zig_members", "arguments": args}
            });
            let resp = handle(&req.to_string()).unwrap();
            assert_eq!(resp["error"]["code"], -32602, "args={args}");
        }
    }

    #[test]
    fn timeout_ms_defaults_and_accepts_valid_values() {
        // zig_run: padrão 7300, teto 300000.
        assert_eq!(timeout_ms_arg(&json!({}), DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS).unwrap(), DEFAULT_TIMEOUT_MS);
        assert_eq!(timeout_ms_arg(&json!({"timeout_ms": 1}), DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS).unwrap(), 1);
        assert_eq!(
            timeout_ms_arg(&json!({"timeout_ms": MAX_TIMEOUT_MS}), DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS).unwrap(),
            MAX_TIMEOUT_MS
        );
        // build/test: padrão 120000, teto 600000.
        assert_eq!(
            timeout_ms_arg(&json!({}), runner::DEFAULT_BUILD_TIMEOUT_MS, runner::MAX_BUILD_TIMEOUT_MS).unwrap(),
            120_000
        );
        assert_eq!(
            timeout_ms_arg(&json!({"timeout_ms": 600_000}), runner::DEFAULT_BUILD_TIMEOUT_MS, runner::MAX_BUILD_TIMEOUT_MS).unwrap(),
            600_000
        );
        assert!(timeout_ms_arg(&json!({"timeout_ms": 600_001}), runner::DEFAULT_BUILD_TIMEOUT_MS, runner::MAX_BUILD_TIMEOUT_MS).is_err());
        assert!(timeout_ms_arg(&json!({"timeout_ms": 0}), DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS).is_err());
    }

    #[test]
    fn bool_arg_defaults_false_and_validates_bool() {
        assert!(!bool_arg(&json!({}), "single").unwrap());
        assert!(bool_arg(&json!({"single": true}), "single").unwrap());
        assert!(!bool_arg(&json!({"single": false}), "single").unwrap());
        assert!(bool_arg(&json!({"single": "sim"}), "single").is_err());
        assert!(bool_arg(&json!({"single": 1}), "single").is_err());
    }

    #[test]
    fn ping_returns_empty_result() {
        let req = r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#;
        let resp = handle(req).unwrap();
        assert_eq!(resp["id"], "p1");
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn parametro_desconhecido_vira_32602_com_nome_e_aceitos_do_esquema() {
        // Ferramenta com parâmetros: lista os aceitos do inputSchema.
        let req = json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {"name": "zig_build", "arguments": {"file": "a.zig", "bogus": 1}}
        });
        let resp = handle(&req.to_string()).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        let msg = resp["error"]["message"].as_str().unwrap();
        assert!(msg.contains("bogus"), "{msg}");
        assert!(msg.contains("file"), "{msg}");
        assert!(msg.contains("single"), "{msg}");
        assert!(msg.contains("timeout_ms"), "{msg}");

        // Ferramenta sem parâmetros: avisa que não aceita parâmetros.
        let req = json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": {"name": "zig_doctor", "arguments": {"extra": true}}
        });
        let resp = handle(&req.to_string()).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        let msg = resp["error"]["message"].as_str().unwrap();
        assert!(msg.contains("extra"), "{msg}");
        assert!(msg.contains("não aceita parâmetros"), "{msg}");
    }

    #[test]
    fn zig_run_valida_args_stdin_e_bin() {
        assert_eq!(list_arg(&json!({}), "args").unwrap(), Vec::<String>::new());
        assert_eq!(list_arg(&json!({"args": ["a", "--help"]}), "args").unwrap(), vec!["a", "--help"]);
        for bad in [json!("a"), json!(123), json!([1]), json!(["ok", null])] {
            let req = json!({
                "jsonrpc": "2.0", "id": 13, "method": "tools/call",
                "params": {"name": "zig_run", "arguments": {"file": "x.zig", "args": bad}}
            });
            let resp = handle(&req.to_string()).unwrap();
            assert_eq!(resp["error"]["code"], -32602, "args={bad}");
        }
        for bad in [json!(42), json!(["a"]), json!(true)] {
            let req = json!({
                "jsonrpc": "2.0", "id": 14, "method": "tools/call",
                "params": {"name": "zig_run", "arguments": {"file": "x.zig", "stdin": bad}}
            });
            let resp = handle(&req.to_string()).unwrap();
            assert_eq!(resp["error"]["code"], -32602, "stdin={bad}");
        }
        let req = json!({
            "jsonrpc": "2.0", "id": 15, "method": "tools/call",
            "params": {"name": "zig_run", "arguments": {"file": "x.zig", "bin": 42}}
        });
        let resp = handle(&req.to_string()).unwrap();
        assert_eq!(resp["error"]["code"], -32602, "bin=42");
    }
}
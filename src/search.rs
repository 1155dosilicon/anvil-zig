//! Ferramenta `zig_search` e comando `search`: procura declarações `pub`
//! pelo nome exato na biblioteca padrão do Zig instalado (`<zig>/lib/std`)
//! e devolve arquivo, linha, assinatura e comentário de doc (`///`) de
//! cada ocorrência.
//!
//! Quando o nome não existe mais na `lib/std` (nome extinto), devolve a
//! ficha de migração correspondente em `cards`; sem ficha, sugere nomes
//! parecidos da `lib/std` em `suggestions`.
//!
//! A busca é textual, linha a linha: reconhece `pub fn`, `pub inline fn`,
//! `pub const` e `pub var` (inclusive aninhados em contêineres). A assinatura
//! vai do `pub` até o `{` do corpo (excluído) ou o `;` final (incluído),
//! juntando continuações em até `MAX_SIGNATURE_LINES` linhas.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;

use crate::cards::{self, Card};
use crate::toolchain::Toolchain;

/// Teto de ocorrências devolvidas, para não inundar o cliente MCP.
pub const MAX_MATCHES: usize = 50;
/// Teto de nomes parecidos sugeridos quando não há ficha.
pub const MAX_SUGGESTIONS: usize = 10;
/// Máximo de linhas unidas ao montar uma assinatura multilinha.
const MAX_SIGNATURE_LINES: usize = 10;

/// Uma declaração encontrada na biblioteca padrão.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Match {
    /// Caminho absoluto do arquivo .zig.
    pub file: String,
    /// Linha da declaração (1-based).
    pub line: usize,
    /// Assinatura sem o corpo, com espaços normalizados.
    pub signature: String,
    /// Comentário de doc (`///`) imediatamente acima, ou `null`.
    pub doc: Option<String>,
}

/// Resultado da busca: ocorrências (até `MAX_MATCHES`) e sinal de corte.
/// Sem ocorrências, pode trazer a ficha do nome extinto (`cards`) ou
/// nomes parecidos da lib/std (`suggestions`).
#[derive(Debug)]
pub struct SearchOutcome {
    pub matches: Vec<Match>,
    pub truncated: bool,
    pub cards: Vec<&'static Card>,
    pub suggestions: Vec<String>,
}

/// Erros que impedem a busca.
#[derive(Debug)]
pub enum SearchError {
    /// A pasta `lib/std` não existe ao lado do binário do Zig.
    StdLibNotFound(String),
    /// Falha de I/O ao percorrer ou ler os fontes.
    Io(String),
}

/// Pasta da biblioteca padrão, relativa ao binário do Zig.
fn std_lib_dir(tc: &Toolchain) -> PathBuf {
    tc.zig
        .parent()
        .unwrap_or(Path::new("."))
        .join("lib")
        .join("std")
}

/// Coleta recursivamente os arquivos .zig, em ordem determinística.
fn collect_zig_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            collect_zig_files(&path, out)?;
        } else if ft.is_file() && path.extension().is_some_and(|e| e == "zig") {
            out.push(path);
        }
    }
    Ok(())
}

/// Nome da declaração `pub` nesta linha, se houver. Aceita modificadores
/// (`inline`, `noinline`, `extern`, `extern "c"`, `export`, `threadlocal`)
/// antes de `fn`, `const` e `var`.
fn pub_decl_name(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("pub ")?;
    let mut rest = rest.trim_start();
    while let Some(r) = ["inline ", "noinline ", "extern ", "export ", "threadlocal "]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
    {
        rest = r.trim_start();
        // Nome da biblioteca: `extern "c" fn ...`.
        if let Some((_, after)) = rest.strip_prefix('"').and_then(|r| r.split_once('"')) {
            rest = after.trim_start();
        }
    }
    for kw in ["fn ", "const ", "var "] {
        if let Some(r) = rest.strip_prefix(kw) {
            let end = r
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(r.len());
            if end > 0 {
                return Some(&r[..end]);
            }
        }
    }
    None
}

/// Avança `chars` até o fechamento de um literal ('...' ou "..."),
/// consumindo a abertura; devolve o trecho consumido (com aspas).
fn take_literal(chars: &mut std::str::CharIndices<'_>, quote: char, start: usize) -> usize {
    let mut end = start + 1;
    while let Some((i, c)) = chars.next() {
        end = i + c.len_utf8();
        if c == '\\' {
            if let Some((j, esc)) = chars.next() {
                end = j + esc.len_utf8();
            }
        } else if c == quote {
            break;
        }
    }
    end
}

/// Monta a assinatura a partir da linha `start`: une até
/// `MAX_SIGNATURE_LINES` linhas e para no `{` do corpo (fora de parênteses
/// e de literais) ou no `;` final. Comentários `//` são descartados.
fn signature_from(lines: &[&str], start: usize) -> String {
    let mut sig = String::new();
    let mut paren: i32 = 0;
    let mut brace: i32 = 0;
    for raw in lines.iter().skip(start).take(MAX_SIGNATURE_LINES) {
        let t = raw.trim();
        let mut chars = t.char_indices();
        let mut cut: Option<usize> = None;
        while let Some((i, c)) = chars.next() {
            match c {
                '\'' | '"' => {
                    take_literal(&mut chars, c, i);
                }
                '/' if t[i..].starts_with("//") => {
                    cut = Some(i);
                    break;
                }
                '(' | '[' => paren += 1,
                ')' | ']' => paren -= 1,
                '{' if paren == 0 && brace == 0 => {
                    cut = Some(i);
                    break;
                }
                '{' => brace += 1,
                '}' => brace -= 1,
                ';' if paren == 0 && brace == 0 => {
                    cut = Some(i + 1); // inclui o ';'
                    break;
                }
                _ => {}
            }
        }
        let piece = match cut {
            Some(i) => &t[..i],
            None => t,
        };
        if !sig.is_empty() && !piece.is_empty() {
            sig.push(' ');
        }
        sig.push_str(piece);
        if cut.is_some() {
            break;
        }
    }
    sig.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Busca o nome exato em um fonte já lido (função pura, testável sem disco).
fn find_in_source(source: &str, name: &str, file: &str) -> Vec<Match> {
    let lines: Vec<&str> = source.lines().collect();
    let mut matches = Vec::new();
    let mut doc: Vec<String> = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim_start();
        if let Some(rest) = t.strip_prefix("///") {
            doc.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            continue;
        }
        if pub_decl_name(t) == Some(name) {
            matches.push(Match {
                file: file.to_string(),
                line: i + 1,
                signature: signature_from(&lines, i),
                doc: if doc.is_empty() { None } else { Some(doc.join("\n")) },
            });
        }
        // Doc só vale para a declaração imediatamente abaixo (contígua).
        doc.clear();
    }
    matches
}

/// Procura declarações `pub` com o nome exato em toda a `lib/std` do Zig.
pub fn search_std(tc: &Toolchain, name: &str) -> Result<SearchOutcome, SearchError> {
    let dir = std_lib_dir(tc);
    if !dir.is_dir() {
        return Err(SearchError::StdLibNotFound(dir.display().to_string()));
    }
    let mut files = Vec::new();
    collect_zig_files(&dir, &mut files)
        .map_err(|e| SearchError::Io(format!("Falha ao percorrer {}: {e}", dir.display())))?;
    files.sort();

    let mut matches = Vec::new();
    for path in files {
        let bytes = std::fs::read(&path)
            .map_err(|e| SearchError::Io(format!("Falha ao ler {}: {e}", path.display())))?;
        let source = String::from_utf8_lossy(&bytes);
        matches.extend(find_in_source(&source, name, &path.display().to_string()));
    }
    let truncated = matches.len() > MAX_MATCHES;
    matches.truncate(MAX_MATCHES);
    Ok(SearchOutcome {
        matches,
        truncated,
        cards: Vec::new(),
        suggestions: Vec::new(),
    })
}

/// Nomes extintos (removidos/renomeados até o Zig 0.17.1) e a ficha que
/// documenta a migração. Só entram nomes que de fato não existem mais
/// como declaração `pub` na lib/std.
pub const EXTINCT: &[(&str, &str)] = &[
    ("argsAlloc", "process-args"),
    ("argsFree", "process-args"),
    ("GeneralPurposeAllocator", "heap-gpa"),
    ("StringArrayHashMap", "array-hash-map"),
    ("AutoArrayHashMap", "array-hash-map"),
    ("BoundedArray", "arraylist-bounded"),
    ("indexOfIgnoreCase", "ascii-find"),
    ("indexOfIgnoreCasePos", "ascii-find"),
    ("bufferedReader", "buffered-reader"),
    ("bufferedWriter", "fs-file-write"),
    ("fixedBufferStream", "fixed-buffer-stream"),
    ("makePath", "fs-makepath"),
    ("stackFallback", "heap-stack-fallback"),
    ("ThreadSafeAllocator", "heap-threadsafe"),
    ("stringifyAlloc", "json-stringify"),
    ("tcpConnectToHost", "net-connect"),
    ("Address", "net-listen"),
    ("getCwd", "process-cwd-path"),
    ("getCwdAlloc", "process-cwd-path"),
    ("getEnvVarOwned", "process-env"),
    ("getEnvMap", "process-env"),
    ("getenv", "process-env"),
    ("getStdIn", "stdin-read"),
    ("getStdOut", "stdout-print"),
    ("getStdErr", "stdout-print"),
    ("WaitGroup", "thread-pool"),
    ("milliTimestamp", "time-timestamp"),
    ("nanoTimestamp", "time-timestamp"),
    ("fromSliceAlloc", "zon-parse"),
    ("root_source_file", "build-root-module"),
    ("@Type", "type-reify"),
    ("@cImport", "cimport"),
    ("@cInclude", "cimport"),
    ("ChildProcess", "child-spawn"),
    ("addStaticLibrary", "build-addlibrary"),
    ("addSharedLibrary", "build-addlibrary"),
    ("linkLibC", "build-link"),
    ("allocPrintZ", "fmt-nomes"),
    ("formatIntBuf", "fmt-nomes"),
    ("fmtSliceHexLower", "fmt-nomes"),
    ("fmtSliceHexUpper", "fmt-nomes"),
    ("fmtIntSizeBin", "fmt-tamanho-duracao"),
    ("fmtIntSizeDec", "fmt-tamanho-duracao"),
    ("fmtDuration", "fmt-tamanho-duracao"),
    ("fmtDurationSigned", "fmt-tamanho-duracao"),
    ("fmtSliceEscapeLower", "fmt-tamanho-duracao"),
    ("fmtSliceEscapeUpper", "fmt-tamanho-duracao"),
    ("FormatOptions", "format"),
    ("selfExePath", "fs-absolute"),
    ("selfExePathAlloc", "fs-absolute"),
    ("trimLeft", "mem-trim"),
    ("trimRight", "mem-trim"),
    ("rand", "rand"),
    ("@boolToInt", "builtins-renomeados"),
    ("@enumToInt", "builtins-renomeados"),
    ("@errorToInt", "builtins-renomeados"),
    ("@floatToInt", "builtins-renomeados"),
    ("@ptrToInt", "builtins-renomeados"),
    ("@intToEnum", "builtins-renomeados"),
    ("@intToError", "builtins-renomeados"),
    ("@intToFloat", "builtins-renomeados"),
    ("@intToPtr", "builtins-renomeados"),
    ("@errSetCast", "builtins-renomeados"),
    ("@byteOffsetOf", "builtins-renomeados"),
    ("@maximum", "builtins-renomeados"),
    ("@minimum", "builtins-renomeados"),
    ("@setCold", "builtins-renomeados"),
    ("isAlNum", "ascii-nomes"),
    ("isAlpha", "ascii-nomes"),
    ("isSpace", "ascii-nomes"),
    ("isCntrl", "ascii-nomes"),
    ("isPunct", "ascii-nomes"),
    ("isGraph", "ascii-nomes"),
    ("absCast", "math-abs"),
    ("absInt", "math-abs"),
];

/// Ficha do nome extinto, se houver. Nomes simples (`argsAlloc`) ou
/// qualificados (`std.process.argsAlloc`, `std.Thread.Mutex`): o último
/// segmento é comparado com a tabela, e caminhos conhecidamente extintos
/// são conferidos por inteiro.
pub fn extinct_card(name: &str) -> Option<&'static Card> {
    let id = EXTINCT.iter().find(|(n, _)| *n == name).map(|(_, id)| *id);
    let id = id.or_else(|| {
        // Caminhos qualificados extintos: o nome simples pode até existir
        // em outro lugar (ex.: Mutex, Pool, Timer, Int, Tuple, sleep, run).
        let qualified: &[(&str, &str)] = &[
            ("std.fs.cwd", "fs-cwd"),
            ("fs.cwd", "fs-cwd"),
            ("std.fs.Dir", "fs-cwd"),
            ("fs.Dir", "fs-cwd"),
            ("std.fs.File", "fs-file-read"),
            ("fs.File", "fs-file-read"),
            ("std.io", "stdout-print"),
            ("std.net", "net-connect"),
            ("std.Thread.sleep", "thread-sleep"),
            ("Thread.sleep", "thread-sleep"),
            ("std.time.sleep", "thread-sleep"),
            ("time.sleep", "thread-sleep"),
            ("std.posix.getenv", "process-env"),
            ("posix.getenv", "process-env"),
            ("std.process.getEnvMap", "process-env"),
            ("process.getEnvMap", "process-env"),
            ("std.process.args", "process-args"),
            ("process.args", "process-args"),
            ("std.json.stringify", "json-stringify"),
            ("json.stringify", "json-stringify"),
            ("std.process.Child.run", "child-run"),
            ("process.Child.run", "child-run"),
            ("Child.run", "child-run"),
            ("std.process.Child.init", "child-spawn"),
            ("process.Child.init", "child-spawn"),
            ("Child.init", "child-spawn"),
            ("std.Thread.Mutex", "thread-mutex"),
            ("Thread.Mutex", "thread-mutex"),
            ("std.Thread.Condition", "thread-condition"),
            ("Thread.Condition", "thread-condition"),
            ("std.Thread.Pool", "thread-pool"),
            ("Thread.Pool", "thread-pool"),
            ("std.time.Timer", "time-timer"),
            ("time.Timer", "time-timer"),
            ("std.time.timestamp", "time-timestamp"),
            ("time.timestamp", "time-timestamp"),
            ("std.meta.Int", "type-int"),
            ("meta.Int", "type-int"),
            ("std.meta.Tuple", "type-tuple"),
            ("meta.Tuple", "type-tuple"),
            ("std.net.Address", "net-listen"),
            ("net.Address", "net-listen"),
            ("std.net.Address.parseIp", "net-listen"),
            ("std.zon.parse.fromSliceAlloc", "zon-parse"),
            ("std.fs.openFileAbsolute", "fs-absolute"),
            ("fs.openFileAbsolute", "fs-absolute"),
            ("std.math.max", "math-builtins"),
            ("std.math.min", "math-builtins"),
            ("std.math.ln", "math-builtins"),
            ("std.mem.set", "mem-set"),
            ("std.mem.readIntBig", "mem-int-endian"),
            ("std.mem.readIntLittle", "mem-int-endian"),
            ("std.mem.readIntNative", "mem-int-endian"),
            ("std.mem.writeIntBig", "mem-int-endian"),
            ("std.mem.writeIntLittle", "mem-int-endian"),
            ("std.mem.writeIntNative", "mem-int-endian"),
            ("std.ComptimeStringMap", "static-string-map"),
            ("std.Thread.RwLock", "thread-sync"),
            ("std.Thread.Semaphore", "thread-sync"),
            ("std.Thread.ResetEvent", "thread-sync"),
            ("std.Thread.Futex", "thread-sync"),
            ("std.posix.open", "posix-arquivos"),
            ("std.posix.write", "posix-arquivos"),
            ("std.posix.close", "posix-arquivos"),
            ("std.posix.isatty", "posix-arquivos"),
            ("std.posix.socket", "posix-arquivos"),
            ("std.posix.connect", "posix-arquivos"),
            ("std.posix.accept", "posix-arquivos"),
            ("std.posix.bind", "posix-arquivos"),
            ("std.posix.listen", "posix-arquivos"),
            ("std.posix.fstat", "posix-arquivos"),
            ("std.posix.unlink", "posix-arquivos"),
            ("std.posix.mkdir", "posix-arquivos"),
            ("std.posix.pipe", "posix-arquivos"),
            ("std.posix.dup2", "posix-arquivos"),
            ("std.posix.fork", "posix-arquivos"),
            ("std.posix.execveZ", "posix-arquivos"),
            ("std.posix.waitpid", "posix-arquivos"),
            ("std.posix.ftruncate", "posix-arquivos"),
            ("std.fifo", "deque"),
            ("std.RingBuffer", "deque"),
            ("std.SegmentedList", "deque"),
            ("std.compress.gzip", "compress-flate"),
            ("std.compress.zlib", "compress-flate"),
            ("std.heap.MemoryPool.init", "memory-pool"),
            ("std.meta.tagName", "meta-nomes"),
            ("std.meta.trait", "meta-nomes"),
            ("std.crypto.utils", "crypto-timing"),
            ("std.posix.exit", "process-exit"),
            ("std.posix.nanosleep", "thread-sleep"),
            ("std.time.Instant", "time-timer"),
            ("std.posix.clock_gettime", "time-timer"),
            ("std.process.hasEnvVar", "process-env"),
            ("std.fmt.format", "fmt-nomes"),
            ("std.TailQueue", "linkedlist"),
            ("@fabs", "math-abs"),
            ("std.sort.sort", "mem-sort"),
            ("std.json.parse", "json-parse"),
            ("std.json.parseFree", "json-parse"),
            ("std.json.TokenStream", "json-parse"),
            ("std.os.exit", "process-exit"),
            ("std.os.argv", "process-args"),
            ("std.atomic.Atomic", "atomic-value"),
            ("std.math.fabs", "math-abs"),
            ("std.mem.copy", "mem-copy"),
            ("mem.copy", "mem-copy"),
            ("std.mem.split", "mem-split"),
            ("mem.split", "mem-split"),
            ("std.mem.tokenize", "mem-split"),
            ("mem.tokenize", "mem-split"),
            ("std.mem.page_size", "heap-page-size"),
            ("mem.page_size", "heap-page-size"),
            ("std.rand", "rand"),
            ("std.crypto.random", "random-io"),
            ("crypto.random", "random-io"),
            ("std.Build.args", "build-args"),
            ("Build.args", "build-args"),
            ("std.Build.Graph.env_map", "build-environ"),
            ("Build.Graph.env_map", "build-environ"),
            ("std.Build.Step.Compile.linkLibC", "build-link"),
            ("std.Build.Step.Compile.linkSystemLibrary", "build-link"),
            ("std.Build.Step.Compile.addIncludePath", "build-link"),
            ("std.Build.Step.Compile.addCSourceFile", "build-link"),
            ("std.Build.Step.Compile.addObjectFile", "build-link"),
            ("std.ArrayList.init", "arraylist"),
            ("ArrayList.init", "arraylist"),
            ("std.PriorityQueue.init", "pqueue"),
            ("PriorityQueue.init", "pqueue"),
            ("std.PriorityDequeue.init", "pqueue"),
            ("PriorityDequeue.init", "pqueue"),
        ];
        qualified.iter().find(|(n, _)| *n == name).map(|(_, id)| *id)
    });
    // Nome qualificado cujo último segmento é um nome extinto conhecido
    // (ex.: std.process.argsAlloc -> argsAlloc).
    let id = id.or_else(|| {
        let last = name.rsplit('.').next().unwrap_or(name);
        EXTINCT.iter().find(|(n, _)| *n == last).map(|(_, id)| *id)
    });
    let id = id?;
    cards::CARDS.iter().find(|c| c.id == id)
}

/// Distância de edição (Levenshtein) entre dois nomes, em bytes ASCII.
fn edit_distance(a: &[u8], b: &[u8]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Nomes parecidos com `query`, ordenados por proximidade (distância de
/// edição, depois alfabético). Aceita distância <= max(2, len/3), sempre menor
/// que o próprio nome, ou contenção de substring (mínimo 3 caracteres; um nome
/// contido na consulta precisa cobrir pelo menos metade dela). Função pura.
pub fn suggest_names(names: &[String], query: &str) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let threshold = 2.max(q.len() / 3).min(q.len().saturating_sub(1));
    let mut scored: Vec<(usize, &String)> = names
        .iter()
        .filter_map(|n| {
            let l = n.to_ascii_lowercase();
            let d = edit_distance(q.as_bytes(), l.as_bytes());
            let substring = q.len() >= 3 && (l.contains(&q) || (l.len() * 2 >= q.len() && q.contains(&l)));
            if d <= threshold || substring {
                Some((d, n))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    scored.truncate(MAX_SUGGESTIONS);
    scored.into_iter().map(|(_, n)| n.clone()).collect()
}

/// Builtins renomeados e o nome atual de cada um.
const RENAMED_BUILTINS: &[(&str, &str)] = &[
    ("@boolToInt", "@intFromBool"),
    ("@enumToInt", "@backingInt"),
    ("@errorToInt", "@intFromError"),
    ("@floatToInt", "@trunc"),
    ("@ptrToInt", "@intFromPtr"),
    ("@intToEnum", "@fromBackingInt"),
    ("@intToError", "@errorFromInt"),
    ("@intToFloat", "@floatFromInt"),
    ("@intToPtr", "@ptrFromInt"),
    ("@errSetCast", "@errorCast"),
    ("@byteOffsetOf", "@offsetOf"),
    ("@maximum", "@max"),
    ("@minimum", "@min"),
    ("@setCold", "@branchHint"),
];

/// Builtins do Zig instalado, lidos de `lib/std/zig/BuiltinFn.zig`. Vazio se o
/// arquivo não existir ou mudar de formato: quem chama não conclui nada.
pub fn builtin_names(tc: &Toolchain) -> Vec<String> {
    let path = std_lib_dir(tc).join("zig").join("BuiltinFn.zig");
    let source = std::fs::read_to_string(path).unwrap_or_default();
    source
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"')?.strip_suffix("\","))
        .filter(|n| n.starts_with('@') && is_simple_name(n))
        .map(String::from)
        .collect()
}

/// Nome atual de um builtin renomeado.
pub fn renamed_builtin(name: &str) -> Option<&'static str> {
    RENAMED_BUILTINS.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

/// Nome atual de um builtin renomeado ou, sem registro, os mais parecidos.
pub fn suggest_builtins(valid: &[String], name: &str) -> Vec<String> {
    match renamed_builtin(name).filter(|new| valid.iter().any(|v| v == new)) {
        Some(new) => vec![new.to_string()],
        None => suggest_names(valid, name),
    }
}

/// Coleta todos os nomes de declarações `pub` da lib/std (únicos, ordenados).
fn collect_pub_names(tc: &Toolchain) -> Result<Vec<String>, SearchError> {
    let dir = std_lib_dir(tc);
    if !dir.is_dir() {
        return Err(SearchError::StdLibNotFound(dir.display().to_string()));
    }
    let mut files = Vec::new();
    collect_zig_files(&dir, &mut files)
        .map_err(|e| SearchError::Io(format!("Falha ao percorrer {}: {e}", dir.display())))?;
    files.sort();
    let mut names: Vec<String> = Vec::new();
    for path in files {
        let bytes = std::fs::read(&path)
            .map_err(|e| SearchError::Io(format!("Falha ao ler {}: {e}", path.display())))?;
        let source = String::from_utf8_lossy(&bytes);
        for line in source.lines() {
            if let Some(name) = pub_decl_name(line.trim_start()) {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// Ocorrência de um builtin existente: a seção dele na referência da linguagem
/// ou, sem ela, só o nome na lista do compilador.
fn builtin_match(tc: &Toolchain, name: &str) -> Match {
    let path = crate::langref::langref_path(tc);
    let html = std::fs::read(&path).unwrap_or_default();
    if let Some((line, signature, doc)) = crate::langref::builtin_doc(&String::from_utf8_lossy(&html), name) {
        return Match { file: path.display().to_string(), line, signature, doc };
    }
    let path = std_lib_dir(tc).join("zig").join("BuiltinFn.zig");
    let source = std::fs::read_to_string(&path).unwrap_or_default();
    let quoted = format!("\"{name}\"");
    let line = source.lines().position(|l| l.contains(&quoted)).map_or(1, |i| i + 1);
    Match { file: path.display().to_string(), line, signature: name.to_string(), doc: None }
}

/// Busca completa: nome exato na lib/std (ou builtin na referência); sem ocorrências, ficha do nome
/// extinto; sem ficha, nomes parecidos da lib/std.
pub fn search(tc: &Toolchain, name: &str) -> Result<SearchOutcome, SearchError> {
    let mut outcome = search_std(tc, name)?;
    if outcome.matches.is_empty() {
        if let Some(card) = extinct_card(name) {
            outcome.cards.push(card);
        } else if name.starts_with('@') {
            let valid = builtin_names(tc);
            if valid.iter().any(|v| v == name) {
                outcome.matches.push(builtin_match(tc, name));
            } else {
                outcome.suggestions = suggest_builtins(&valid, name);
            }
        } else {
            let names = collect_pub_names(tc)?;
            outcome.suggestions = suggest_names(&names, name);
        }
    }
    Ok(outcome)
}

/// Verifica se um segmento é identificador Zig simples (sem contar `(...)` final).
fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// Nome aceito por `search`/`zig_search`: identificador simples ou builtin
/// (`@Type`, que tem ficha de migração).
pub fn is_simple_name(name: &str) -> bool {
    is_ident(name.strip_prefix('@').unwrap_or(name))
}

/// Para um nome qualificado (com ponto) passado a `search`/`zig_search`,
/// devolve `(type, filter)` prontos para `members`/`zig_members`.
/// Devolve `None` se não for um nome qualificado bem formado.
pub fn qualified_member_call(raw: &str) -> Option<(String, Option<String>)> {
    let s = raw.trim();
    if !s.contains('.') || s.contains('\n') || s.contains('\r') || s.contains(';') {
        return None;
    }
    let mut depth: i32 = 0;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    let raw_segs = crate::lsp::split_type_segments(s);
    if raw_segs.len() < 2 {
        return None;
    }
    for seg in &raw_segs {
        let base = seg.split_once('(').map(|(b, _)| b).unwrap_or(seg);
        if !is_ident(base) {
            return None;
        }
    }
    let mut segs: Vec<&str> = Vec::with_capacity(raw_segs.len() + 1);
    if raw_segs[0] != "std" {
        segs.push("std");
    }
    segs.extend(raw_segs);
    let last = *segs.last()?;
    let split_filter = segs.len() >= 3
        && !last.contains('(')
        && last
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    if split_filter {
        let ty = segs[..segs.len() - 1].join(".");
        Some((ty, Some(last.to_string())))
    } else {
        Some((segs.join("."), None))
    }
}

/// Mensagem com a chamada pronta de `zig_members` (MCP) ou `members` (CLI)
/// para quando alguém passa um nome qualificado (com ponto) a `search`.
pub fn qualified_search_hint(raw: &str, for_mcp: bool) -> Option<String> {
    let (ty, filter) = qualified_member_call(raw)?;
    Some(if for_mcp {
        match filter {
            Some(f) => format!(
                "zig_search aceita apenas nome simples (sem ponto). Para ver {raw}, use zig_members com type=\"{ty}\" e filter=\"{f}\"."
            ),
            None => format!(
                "zig_search aceita apenas nome simples (sem ponto). Para ver {raw}, use zig_members com type=\"{ty}\"."
            ),
        }
    } else {
        match filter {
            Some(f) => format!(
                "search aceita apenas nome simples (sem ponto). Para ver {raw}, use: anvil-zig members {ty} --grep {f}"
            ),
            None => format!(
                "search aceita apenas nome simples (sem ponto). Para ver {raw}, use: anvil-zig members {ty}"
            ),
        }
    })
}

/// Ponto de entrada do comando `search` no CLI: imprime o JSON
/// `{"matches", "truncated", "cards", "suggestions"}` em stdout;
/// lista vazia também é sucesso.
pub fn run(name: &str) -> ExitCode {
    if let Some(hint) = qualified_search_hint(name, false) {
        eprintln!("{hint}");
        return ExitCode::from(2);
    }
    if name.contains('.') {
        eprintln!(
            "search aceita apenas nome simples (sem ponto). Para ver membros de um tipo, use: anvil-zig members <tipo> [--grep <termo>]"
        );
        return ExitCode::from(2);
    }
    if !is_simple_name(name) {
        eprintln!("O nome deve ser um identificador Zig simples: {name:?}");
        return ExitCode::from(2);
    }
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    let outcome = match search(&tc, name) {
        Ok(outcome) => outcome,
        Err(SearchError::StdLibNotFound(dir)) => {
            eprintln!("Biblioteca padrão do Zig não encontrada: {dir}");
            return ExitCode::FAILURE;
        }
        Err(SearchError::Io(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    let payload = serde_json::json!({
        "matches": outcome.matches,
        "truncated": outcome.truncated,
        "cards": outcome.cards,
        "suggestions": outcome.suggestions,
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("Falha ao serializar resultado: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pub_decl_name_reconhece_formas_comuns() {
        assert_eq!(pub_decl_name("pub fn ArrayList(comptime T: type) type {"), Some("ArrayList"));
        assert_eq!(pub_decl_name("pub const Foo = struct {"), Some("Foo"));
        assert_eq!(pub_decl_name("pub var counter: u32 = 0;"), Some("counter"));
        assert_eq!(pub_decl_name("pub inline fn writeAll(self: T) !void {"), Some("writeAll"));
        assert_eq!(pub_decl_name("pub extern fn puts(s: [*:0]const u8) c_int;"), Some("puts"));
        assert_eq!(pub_decl_name("const Foo = struct {"), None);
        assert_eq!(pub_decl_name("fn foo() void {}"), None);
        assert_eq!(pub_decl_name("pub const"), None);
        assert_eq!(pub_decl_name("// pub fn foo() void {}"), None);
    }

    #[test]
    fn assinatura_para_no_corpo_e_inclui_ponto_e_virgula() {
        let src = concat!(
            "pub fn ArrayList(comptime T: type) type {\n",
            "    return X;\n",
            "}\n",
            "pub const Alias = @import(\"x.zig\").Thing;\n",
        );
        let lines: Vec<&str> = src.lines().collect();
        assert_eq!(signature_from(&lines, 0), "pub fn ArrayList(comptime T: type) type");
        assert_eq!(signature_from(&lines, 3), "pub const Alias = @import(\"x.zig\").Thing;");
    }

    #[test]
    fn assinatura_multilinha_e_parametro_struct_anonimo() {
        let src = concat!(
            "pub fn init(\n",
            "    allocator: Allocator,\n",
            "    opts: struct { cap: usize = 0 },\n",
            ") !Self {\n",
            "    return .{};\n",
            "}\n",
        );
        let lines: Vec<&str> = src.lines().collect();
        assert_eq!(
            signature_from(&lines, 0),
            "pub fn init( allocator: Allocator, opts: struct { cap: usize = 0 }, ) !Self"
        );
    }

    #[test]
    fn find_in_source_captura_doc_linha_e_assinatura() {
        let src = concat!(
            "/// A contiguous, growable list.\n",
            "///\n",
            "/// Use `empty` to start.\n",
            "pub fn ArrayList(comptime T: type) type {\n",
            "    return X;\n",
            "}\n",
            "\n",
            "pub const ArrayListUnmanaged = ArrayList;\n",
        );
        let m = find_in_source(src, "ArrayList", "/std/std.zig");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].file, "/std/std.zig");
        assert_eq!(m[0].line, 4);
        assert_eq!(m[0].signature, "pub fn ArrayList(comptime T: type) type");
        assert_eq!(
            m[0].doc.as_deref(),
            Some("A contiguous, growable list.\n\nUse `empty` to start.")
        );
    }

    #[test]
    fn doc_nao_contiguo_nao_vaza_e_nome_exato() {
        let src = concat!(
            "/// doc solto\n",
            "\n",
            "pub const Foo = u8;\n",
            "const Bar = u8;\n",
            "pub const FooBar = u16;\n",
        );
        let m = find_in_source(src, "Foo", "x.zig");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].line, 3);
        assert_eq!(m[0].doc, None);
        assert!(find_in_source(src, "Bar", "x.zig").is_empty());
        assert!(find_in_source(src, "FooBar", "x.zig").len() == 1);
    }

    #[test]
    fn declaracao_aninhada_em_struct_e_encontrada() {
        let src = concat!(
            "pub const Outer = struct {\n",
            "    /// Inner doc.\n",
            "    pub fn init() Outer {\n",
            "        return .{};\n",
            "    }\n",
            "};\n",
        );
        let m = find_in_source(src, "init", "x.zig");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].line, 3);
        assert_eq!(m[0].signature, "pub fn init() Outer");
        assert_eq!(m[0].doc.as_deref(), Some("Inner doc."));
    }

    #[test]
    fn literal_com_chave_nao_encerra_assinatura() {
        let src = "pub fn sep(c: u8 = '{') void {\n    _ = c;\n}\n";
        let lines: Vec<&str> = src.lines().collect();
        assert_eq!(signature_from(&lines, 0), "pub fn sep(c: u8 = '{') void");
    }

    #[test]
    fn std_lib_dir_fica_ao_lado_do_binario() {
        let tc = Toolchain::resolve(Some(Path::new("/tc")), Path::new("/"));
        assert_eq!(std_lib_dir(&tc), Path::new("/tc/zig-0.17.1/lib/std"));
    }

    #[test]
    fn search_std_sem_lib_std_devolve_erro() {
        let tc = Toolchain::resolve(Some(Path::new("/nao-existe-anvil-search")), Path::new("/"));
        match search_std(&tc, "ArrayList") {
            Err(SearchError::StdLibNotFound(p)) => assert!(p.contains("lib/std")),
            other => panic!("esperava StdLibNotFound, veio: {other:?}"),
        }
    }

    #[test]
    fn extinct_card_devolve_a_ficha_certa() {
        assert_eq!(extinct_card("argsAlloc").unwrap().id, "process-args");
        assert_eq!(extinct_card("GeneralPurposeAllocator").unwrap().id, "heap-gpa");
        assert_eq!(extinct_card("getStdOut").unwrap().id, "stdout-print");
        assert_eq!(extinct_card("std.process.argsAlloc").unwrap().id, "process-args");
        assert_eq!(extinct_card("std.Thread.Mutex").unwrap().id, "thread-mutex");
        assert_eq!(extinct_card("std.fs.cwd").unwrap().id, "fs-cwd");
        assert_eq!(extinct_card("std.fs.Dir").unwrap().id, "fs-cwd");
        assert_eq!(extinct_card("std.fs.File").unwrap().id, "fs-file-read");
        assert_eq!(extinct_card("@Type").unwrap().id, "type-reify");
        assert_eq!(extinct_card("std.time.sleep").unwrap().id, "thread-sleep");
        assert_eq!(extinct_card("nanoTimestamp").unwrap().id, "time-timestamp");
        assert_eq!(extinct_card("std.posix.getenv").unwrap().id, "process-env");
        assert_eq!(extinct_card("getEnvMap").unwrap().id, "process-env");
        assert_eq!(extinct_card("std.process.args").unwrap().id, "process-args");
        assert_eq!(extinct_card("std.ChildProcess").unwrap().id, "child-spawn");
        assert_eq!(extinct_card("std.json.stringify").unwrap().id, "json-stringify");
        assert_eq!(extinct_card("std.Thread.Condition").unwrap().id, "thread-condition");
        assert_eq!(extinct_card("std.mem.split").unwrap().id, "mem-split");
        assert_eq!(extinct_card("std.mem.trimLeft").unwrap().id, "mem-trim");
        assert_eq!(extinct_card("std.mem.page_size").unwrap().id, "heap-page-size");
        assert_eq!(extinct_card("mem.page_size").unwrap().id, "heap-page-size");
        assert_eq!(extinct_card("std.crypto.random").unwrap().id, "random-io");
        assert_eq!(extinct_card("std.rand").unwrap().id, "rand");
        assert_eq!(extinct_card("std.ArrayList.init").unwrap().id, "arraylist");
        assert_eq!(extinct_card("std.PriorityQueue.init").unwrap().id, "pqueue");
        assert_eq!(extinct_card("std.PriorityDequeue.init").unwrap().id, "pqueue");
        // Nomes vivos não têm ficha.
        assert!(extinct_card("ArrayList").is_none());
        assert!(extinct_card("NaoExisteAnvilZig").is_none());
        // Toda id da tabela existe em CARDS.
        for (_, id) in EXTINCT {
            assert!(cards::CARDS.iter().any(|c| c.id == *id), "id órfã: {id}");
        }
    }

    #[test]
    fn suggest_names_ordena_por_proximidade_e_case() {
        let names: Vec<String> = ["ArrayList", "ArrayListUnmanaged", "ArrayHashMap", "HashMap", "fs"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let s = suggest_names(&names, "ArrayLst");
        assert_eq!(s.first().map(String::as_str), Some("ArrayList"));
        // Substring: nome vivo que contém a consulta entra na sugestão.
        let s = suggest_names(&names, "ArrayList");
        assert_eq!(s.first().map(String::as_str), Some("ArrayList"));
        assert!(s.contains(&"ArrayListUnmanaged".to_string()));
        // Case-insensitive.
        assert!(suggest_names(&names, "arraylist").contains(&"ArrayList".to_string()));
        // Nada parecido: lista vazia.
        assert!(suggest_names(&names, "NaoExisteAnvilZig").is_empty());
    }

    #[test]
    fn suggest_names_nao_sugere_nomes_curtos_sem_relacao() {
        let names: Vec<String> =
            ["Io", "Tz", "c", "DW", "Fe", "Buffer", "buffered", "Writer"].map(String::from).to_vec();
        assert_eq!(suggest_names(&names, "io"), vec!["Io"]);
        assert_eq!(suggest_names(&names, "bufferedWriterr"), vec!["buffered"]);
    }

    #[test]
    fn suggest_builtins_usa_o_nome_novo_quando_existe() {
        let valid: Vec<String> = ["@fromBackingInt", "@intCast"].map(String::from).to_vec();
        assert_eq!(suggest_builtins(&valid, "@intToEnum"), vec!["@fromBackingInt"]);
        // Sem o nome novo no Zig instalado, cai para os parecidos.
        assert_eq!(suggest_builtins(&valid, "@maximum"), Vec::<String>::new());
        assert_eq!(suggest_builtins(&valid, "@intCst"), vec!["@intCast"]);
    }

    #[test]
    fn todo_builtin_existente_e_encontrado_na_referencia() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("toolchain");
        let tc = Toolchain {
            zig: root.join("zig-0.17.1/zig"),
            zls: root.join("zls-0.17.1/zls"),
            root,
        };
        if !tc.zig.is_file() {
            return;
        }
        let names = builtin_names(&tc);
        assert!(names.len() > 100, "{}", names.len());
        let out = search(&tc, "@memcpy").unwrap();
        assert_eq!(out.matches.len(), 1);
        assert!(out.suggestions.is_empty());
        assert!(out.matches[0].signature.starts_with("@memcpy(noalias dest"), "{:?}", out.matches);
        assert!(out.matches[0].doc.as_deref().unwrap().contains("copies bytes"));
        let html = std::fs::read_to_string(crate::langref::langref_path(&tc)).unwrap();
        let sem: Vec<&String> =
            names.iter().filter(|n| crate::langref::builtin_doc(&html, n).is_none()).collect();
        // Sem seção na referência oficial: cai na lista do compilador.
        assert!(sem.len() < 10, "{sem:?}");
        for name in sem {
            let found = builtin_match(&tc, name);
            let source = std::fs::read_to_string(&found.file).unwrap();
            assert!(source.lines().nth(found.line - 1).unwrap().contains(name.as_str()), "{found:?}");
        }
        // Nenhum nome novo que sugerimos pode ser obsoleto no Zig instalado.
        for (old, new) in RENAMED_BUILTINS {
            let found = &search(&tc, new).unwrap().matches[0];
            let doc = found.doc.as_deref().unwrap_or_default();
            assert!(!doc.contains("Deprecated"), "{old} -> {new}: {doc}");
        }
        assert!(!search(&tc, "@memcpi").unwrap().suggestions.is_empty());
    }

    #[test]
    fn suggest_names_respeita_o_teto() {
        let names: Vec<String> = (0..30).map(|i| format!("Foo{i:02}")).collect();
        let s = suggest_names(&names, "Foo");
        assert_eq!(s.len(), MAX_SUGGESTIONS);
    }

    #[test]
    fn edit_distance_basico() {
        assert_eq!(edit_distance(b"", b""), 0);
        assert_eq!(edit_distance(b"abc", b"abc"), 0);
        assert_eq!(edit_distance(b"abc", b"abd"), 1);
        assert_eq!(edit_distance(b"arraylst", b"arraylist"), 1);
        assert_eq!(edit_distance(b"", b"abc"), 3);
    }

    #[test]
    fn qualified_search_hint_monta_chamada_pronta_mcp_e_cli() {
        let mcp = qualified_search_hint("std.Io.Dir.openFile", true).unwrap();
        assert!(mcp.contains("zig_members"), "{mcp}");
        assert!(mcp.contains("type=\"std.Io.Dir\""), "{mcp}");
        assert!(mcp.contains("filter=\"openFile\""), "{mcp}");

        let cli = qualified_search_hint("std.Io.Dir.openFile", false).unwrap();
        assert!(cli.contains("anvil-zig members std.Io.Dir --grep openFile"), "{cli}");

        let tipo = qualified_search_hint("std.process.Init", true).unwrap();
        assert!(tipo.contains("type=\"std.process.Init\""), "{tipo}");
        assert!(!tipo.contains("filter="), "{tipo}");

        let cli_tipo = qualified_search_hint("std.process.Init", false).unwrap();
        assert!(cli_tipo.contains("anvil-zig members std.process.Init"), "{cli_tipo}");

        let gen = qualified_search_hint("std.ArrayList(u8).append", true).unwrap();
        assert!(gen.contains("type=\"std.ArrayList(u8)\""), "{gen}");
        assert!(gen.contains("filter=\"append\""), "{gen}");

        assert!(qualified_search_hint("ArrayList", true).is_none());
        assert!(qualified_search_hint("std.Io.", true).is_none());
    }
}
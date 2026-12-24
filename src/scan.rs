//! Varredura estática (`scan` e `zig_scan`): encontra APIs removidas e
//! sintaxes antigas do Zig sem compilar (Camada 1 via ZLS + Camada 2 simbólica).

use std::borrow::Cow;
use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;

use crate::cards::{self, Card, Pattern};
use crate::lsp::{self, CompletionItem, LspError, LspSession};
use crate::search;
use crate::toolchain::Toolchain;

pub const MAX_FINDINGS: usize = 200;
const MAX_SUGGESTIONS: usize = 3;
const MAX_TYPE_ARGS_CHARS: usize = 200;
const EXTRA_PATTERNS: &[Pattern] = &[
    Pattern::Seq(&["@fence"]), Pattern::CompileMethod("install"), Pattern::CompileMethod("run"),
];
const OLD_TYPE_TAGS: &[&str] = &[
    "Type", "Void", "Bool", "NoReturn", "Int", "Float", "Pointer", "Array", "Struct",
    "ComptimeFloat", "ComptimeInt", "Undefined", "Null", "Optional", "ErrorUnion", "ErrorSet",
    "Enum", "Union", "Fn", "Opaque", "Frame", "AnyFrame", "Vector", "EnumLiteral",
];
const NON_VAL_KW: &[&str] = &["return", "try", "else", "const", "var", "pub", "comptime", "fn"];
const PTR_QUALS: &[&str] = &[
    "const", "volatile", "allowzero", "align", "addrspace", "anyopaque", "callconv",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub name: String,
    pub card: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ScanReport {
    pub files: usize,
    pub findings: Vec<Finding>,
    pub cards: Vec<&'static Card>,
    pub truncated: bool,
}

#[derive(Debug)]
pub enum ScanError { NotFound(String), Io(String), Lsp(LspError) }

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::NotFound(p) => write!(f, "Arquivo ou pasta não encontrado: {p}"),
            ScanError::Io(m) => f.write_str(m),
            ScanError::Lsp(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind { Ident, Builtin, QIdent, Number, Str, Punct }

#[derive(Debug, Clone, Copy)]
struct Tok<'a> { kind: TokKind, text: &'a str, offset: usize }

/// Passo num caminho estático: `.campo` (guardando o offset do `.`) ou
/// argumentos `(T, ...)` de função que devolve `type`.
enum Step<'a> {
    Field { name: &'a str, dot_offset: usize },
    Call { args: &'a str, open_idx: usize },
}

/// Resultado de caminhar por um caminho `std...` consultando o ZLS.
enum Walk<'a> {
    Done { path: String, completed: bool },
    Missing { failing: String, full: String, seg: &'a str, names: Vec<String>, dot_offset: usize },
}

/// Sessão ZLS com cache de consultas estáticas (A) por expressão `std...`.
struct ZlsCache { sess: LspSession, memo: HashMap<String, Vec<CompletionItem>> }

impl ZlsCache {
    /// Consulta estática (A) no ZLS com cache por expressão.
    fn members(&mut self, expr: &str) -> Result<&[CompletionItem], LspError> {
        if !self.memo.contains_key(expr) {
            let items = self.sess.complete_static(expr)?;
            self.memo.insert(expr.to_string(), items.into_iter().filter(lsp::is_member_item).collect());
        }
        Ok(self.memo[expr].as_slice())
    }

    /// Verdadeiro se `path` aponta para uma função que devolve `type`.
    fn is_type_fn(&mut self, path: &str) -> Result<bool, LspError> {
        let segs = lsp::split_type_segments(path);
        let Some((&last, rest)) = segs.split_last() else { return Ok(false) };
        if rest.is_empty() || last.contains('(') { return Ok(false); }
        let items = self.members(&rest.join("."))?;
        Ok(items.iter().find(|it| it.label == last).is_some_and(lsp::is_type_fn_item))
    }

    /// Caminha por `steps` a partir de `path`, seguindo funções que devolvem `type`.
    fn walk<'a>(&mut self, mut path: String, steps: &[Step<'a>]) -> Result<Walk<'a>, LspError> {
        for (idx, step) in steps.iter().enumerate() {
            match *step {
                Step::Call { args, .. } => {
                    if !self.is_type_fn(&path)? { return Ok(Walk::Done { path, completed: false }); }
                    path.push_str(args);
                }
                Step::Field { name: seg, dot_offset } => {
                    let items = self.members(&path)?;
                    if items.is_empty() { return Ok(Walk::Done { path, completed: false }); }
                    let Some(found) = items.iter().find(|it| it.label == seg) else {
                        let failing = format!("{path}.{seg}");
                        let full = append_fields(&failing, &steps[idx + 1..]);
                        let names = items.iter().map(|it| it.label.clone()).collect();
                        return Ok(Walk::Missing { failing, full, seg, names, dot_offset });
                    };
                    let next_call = matches!(steps.get(idx + 1), Some(Step::Call { .. }));
                    let stop = lsp::is_fn_item(found) && !(lsp::is_type_fn_item(found) && next_call);
                    path.push_str(&format!(".{seg}"));
                    if stop { return Ok(Walk::Done { path, completed: idx + 1 == steps.len() }); }
                }
            }
        }
        Ok(Walk::Done { path, completed: true })
    }
}

/// Anexa a `base` os `.campo` consecutivos no início de `steps`.
fn append_fields(base: &str, steps: &[Step<'_>]) -> String {
    let mut out = base.to_string();
    for f in steps.iter().map_while(|s| match s { Step::Field { name, .. } => Some(*name), _ => None }) {
        out.push_str(&format!(".{f}"));
    }
    out
}

/// Avança até a aspa de fechamento de literal ou identificador citado, tratando escapes.
fn scan_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    while i < bytes.len() && bytes[i] != quote && bytes[i] != b'\n' {
        i += if bytes[i] == b'\\' && i + 1 < bytes.len() { 2 } else { 1 };
    }
    i + usize::from(bytes.get(i) == Some(&quote))
}

fn advance(bytes: &[u8], mut i: usize, pred: fn(u8) -> bool) -> usize {
    while i < bytes.len() && pred(bytes[i]) { i += 1; }
    i
}

/// Texto do arquivo; cada byte fora de UTF-8 vira um `?`, para as colunas (em
/// bytes) continuarem iguais às do Zig.
fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(bytes) { return Cow::Borrowed(text); }
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|_| '?'));
    }
    Cow::Owned(out)
}

/// Tokeniza Zig ignorando comentários e mantendo literais como `Str`, com offsets exatos.
fn tokenize(src: &str) -> Vec<Tok<'_>> {
    let bytes = src.as_bytes();
    let is_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
    let is_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && next == Some(b'/') {
            i = advance(bytes, i + 2, |b| b != b'\n');
        } else {
            let (end, kind) = match c {
                b'\\' if next == Some(b'\\') => (advance(bytes, i + 2, |b| b != b'\n'), TokKind::Str),
                b'"' | b'\'' => (scan_quoted(bytes, i + 1, c), TokKind::Str),
                b'@' if next == Some(b'"') => (scan_quoted(bytes, i + 2, b'"'), TokKind::QIdent),
                b'@' if next.is_some_and(is_start) => (advance(bytes, i + 2, is_cont), TokKind::Builtin),
                x if is_start(x) => (advance(bytes, i + 1, is_cont), TokKind::Ident),
                x if x.is_ascii_digit() => (advance(bytes, i + 1, is_cont), TokKind::Number),
                b'*' => (advance(bytes, i + 1, |b| b == b'*'), TokKind::Punct),
                b'=' if next == Some(b'>') => (i + 2, TokKind::Punct),
                _ => (i + src[i..].chars().next().map_or(1, char::len_utf8), TokKind::Punct),
            };
            out.push(Tok { kind, text: &src[i..end], offset: i });
            i = end;
        }
    }
    out
}

/// Índices de início de cada linha para converter byte offset em `(linha, coluna)` 1-based.
fn line_starts(src: &str) -> Vec<usize> {
    let lines = src.bytes().enumerate().filter(|&(_, b)| b == b'\n').map(|(i, _)| i + 1);
    std::iter::once(0).chain(lines).collect()
}

/// Converte byte offset em `(linha, coluna)` base 1, com coluna em bytes
/// desde o começo da linha (como nos diagnósticos do Zig).
fn line_col(starts: &[usize], offset: usize) -> (u32, u32) {
    let idx = starts.partition_point(|&s| s <= offset).saturating_sub(1);
    ((idx + 1) as u32, (offset - starts[idx] + 1) as u32)
}

fn tok_at<'a>(tokens: &[Tok<'a>], i: usize) -> Option<&'a str> {
    tokens.get(i).filter(|t| t.kind != TokKind::Str).map(|t| t.text)
}

fn ident_at<'a>(tokens: &[Tok<'a>], i: usize) -> Option<&'a str> {
    tokens.get(i).filter(|t| t.kind == TokKind::Ident).map(|t| t.text)
}

/// Compara uma sequência de tokens exata, nunca casando literais `Str`.
fn tok_eq(tokens: &[Tok<'_>], i: usize, seq: &[&str]) -> bool {
    seq.iter().enumerate().all(|(k, &exp)| tok_at(tokens, i + k) == Some(exp))
}

/// Verdadeiro para `@import("std")` (ou `"std.zig"` / `".../std.zig"` na própria std).
fn is_std_import_at(tokens: &[Tok<'_>], i: usize) -> bool {
    let ok = tok_eq(tokens, i, &["@import", "("]) && tok_at(tokens, i + 3) == Some(")");
    ok && tokens.get(i + 2).is_some_and(|lit| {
        let s = lit.text.trim_matches('"');
        lit.kind == TokKind::Str && (s == "std" || s == "std.zig" || s.ends_with("/std.zig"))
    })
}

/// Acha o delimitador par de `tokens[start]` andando para frente (`fwd`) ou para trás.
fn match_delim(tokens: &[Tok<'_>], start: usize, open: &str, close: &str, fwd: bool) -> Option<usize> {
    let (push, pop) = if fwd { (open, close) } else { (close, open) };
    if tok_at(tokens, start) != Some(push) { return None; }
    let mut depth = 0usize;
    let mut cur = Some(start);
    while let Some(k) = cur {
        depth = depth + usize::from(tokens[k].text == push) - usize::from(tokens[k].text == pop);
        if depth == 0 { return Some(k); }
        cur = if fwd { (k + 1 < tokens.len()).then_some(k + 1) } else { k.checked_sub(1) };
    }
    None
}

/// Lê uma cadeia consecutiva de `.campo` e `(args)` (até 200 chars sem quebra nem `;`).
fn parse_chain<'a>(src: &'a str, tokens: &[Tok<'a>], start: usize) -> (usize, Vec<Step<'a>>) {
    let mut j = start;
    let mut steps = Vec::new();
    while j < tokens.len() {
        if tok_at(tokens, j) == Some(".") {
            let Some(field) = ident_at(tokens, j + 1) else { break };
            steps.push(Step::Field { name: field, dot_offset: tokens[j].offset });
            j += 2;
        } else if let Some(close) = match_delim(tokens, j, "(", ")", true) {
            let args = &src[tokens[j].offset..tokens[close].offset + 1];
            if args.contains(['\n', '\r', ';']) || args.chars().count() > MAX_TYPE_ARGS_CHARS { break; }
            steps.push(Step::Call { args, open_idx: j });
            j = close + 1;
        } else {
            break;
        }
    }
    (j, steps)
}

/// Resolve o alvo `std...` de `const X = ...;` (`@import("std")`, apelidos ou `T(args)`).
fn alias_target(
    src: &str, tokens: &[Tok<'_>], i: usize, aliases: &HashMap<&str, String>, zls: &mut ZlsCache,
) -> Result<Option<String>, LspError> {
    if !tok_eq(tokens, i, &["const"]) || tok_at(tokens, i + 2) != Some("=") { return Ok(None); }
    let (base, chain_start) = if is_std_import_at(tokens, i + 3) {
        ("std".to_string(), i + 7)
    } else if let Some(b) = ident_at(tokens, i + 3).and_then(|n| aliases.get(n)) {
        (b.clone(), i + 4)
    } else {
        return Ok(None);
    };
    let (end, steps) = parse_chain(src, tokens, chain_start);
    if tok_at(tokens, end) != Some(";") { return Ok(None); }
    if !steps.iter().any(|s| matches!(s, Step::Call { .. })) {
        return Ok(Some(append_fields(&base, &steps)));
    }
    match zls.walk(base, &steps)? {
        Walk::Done { path, completed: true } => Ok(Some(path)),
        _ => Ok(None),
    }
}

/// Verifica se `|` em `i` abre captura `|a, *b|` (só nomes, `*` e `,` até o próximo `|`).
fn capture_end(tokens: &[Tok<'_>], i: usize) -> Option<usize> {
    let end = (i + 1..tokens.len()).find(|&k| tok_at(tokens, k) == Some("|"))?;
    let inner = &tokens[i + 1..end];
    let only_ok = inner.iter().all(|t| t.kind == TokKind::Ident || matches!(t.text, "*" | ","));
    let has_ident = inner.iter().any(|t| t.kind == TokKind::Ident);
    (only_ok && has_ident).then_some(end)
}

/// Extrai apelidos da `std` e o conjunto de apelidos redefinidos no arquivo.
fn extract_aliases<'a>(
    src: &str, tokens: &[Tok<'a>], zls: &mut ZlsCache,
) -> Result<(HashMap<&'a str, String>, HashSet<&'a str>), LspError> {
    let mut aliases: HashMap<&str, String> = HashMap::new();
    let mut alias_pos = HashSet::new();
    for _ in 0..4 {
        for i in 0..tokens.len() {
            let Some(name) = ident_at(tokens, i + 1) else { continue };
            let Some(target) = alias_target(src, tokens, i, &aliases, zls)? else { continue };
            if *aliases.entry(name).or_insert_with(|| target.clone()) == target { alias_pos.insert(i); }
        }
    }
    let mut redefined = HashSet::new();
    let mut delims = Vec::new();
    let mut mark = |name: Option<&'a str>| {
        if let Some(n) = name.filter(|n| aliases.contains_key(n)) { redefined.insert(n); }
    };
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        match t.text {
            "(" | "{" | "[" => delims.push(t.text),
            ")" | "}" | "]" => { delims.pop(); }
            "const" | "var" | "fn" if !alias_pos.contains(&i) => mark(ident_at(tokens, i + 1)),
            "|" if i > 0 && matches!(tokens[i - 1].text, ")" | "catch" | "else" | "=>" | "errdefer") => {
                if let Some(end) = capture_end(tokens, i) {
                    for k in i + 1..end { mark(ident_at(tokens, k)); }
                    i = end;
                }
            }
            _ => {}
        }
        if delims.last() == Some(&"(") && matches!(t.text, "(" | ",") {
            let mut j = i + 1;
            while matches!(tok_at(tokens, j), Some("comptime" | "noalias")) { j += 1; }
            if tok_at(tokens, j + 1) == Some(":") { mark(ident_at(tokens, j)); }
        }
        i += 1;
    }
    Ok((aliases, redefined))
}

/// Procura ficha pelo caminho inteiro escrito (sem argumentos de tipo) e depois pelo trecho falho.
fn lookup_card(full_path: &str, failing_path: &str) -> Option<&'static Card> {
    let stripped_full = lsp::strip_all_type_args(full_path);
    let stripped_fail = lsp::strip_all_type_args(failing_path);
    let segs: Vec<&str> = stripped_full.split('.').collect();
    let min_len = stripped_fail.split('.').count();
    (min_len..=segs.len()).rev().find_map(|len| search::extinct_card(&segs[..len].join(".")))
}

/// Camada 1: percorre caminhos da `std` (apelidos ou `@import("std")` direto) via ZLS.
fn scan_layer1(
    file: &str, src: &str, starts: &[usize], tokens: &[Tok<'_>],
    zls: &mut ZlsCache, out: &mut Vec<Finding>,
) -> Result<(), LspError> {
    let (aliases, redefined) = extract_aliases(src, tokens, zls)?;
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        let prev = i.checked_sub(1).and_then(|p| tok_at(tokens, p));
        let (base, chain_start) = if is_std_import_at(tokens, i) {
            ("std".to_string(), i + 4)
        } else if t.kind == TokKind::Ident
            && !matches!(prev, Some("." | "const" | "var" | "fn" | "error"))
            && aliases.contains_key(t.text)
            && !redefined.contains(t.text)
        {
            (aliases[t.text].clone(), i + 1)
        } else {
            i += 1;
            continue;
        };
        let (end, steps) = parse_chain(src, tokens, chain_start);
        if steps.is_empty() {
            i = chain_start;
            continue;
        }
        let walked = zls.walk(base, &steps)?;
        // `std.ArrayList(u8){}` e `: std.ArrayList(u8) = .{}`: o tipo existe, mas
        // hoje começa com `.empty`.
        if let Walk::Done { path, completed: true } = &walked {
            let list = matches!(lsp::strip_all_type_args(path).as_str(), "std.ArrayList" | "std.ArrayListUnmanaged");
            if list && path.ends_with(')') && (tok_eq(tokens, end, &["{", "}"]) || tok_eq(tokens, end, &["=", ".", "{", "}"])) {
                let (line, column) = line_col(starts, t.offset);
                let name = format!("{path} sem .empty");
                out.push(Finding { file: file.into(), line, column, name, card: Some("arraylist"), suggestions: Vec::new() });
            }
        }
        if let Walk::Missing { failing, full, seg, names, dot_offset } = walked {
            let card = lookup_card(&full, &failing);
            let mut suggestions = card.map_or_else(|| search::suggest_names(&names, seg), |_| Vec::new());
            suggestions.truncate(MAX_SUGGESTIONS);
            let (line, column) = line_col(starts, dot_offset);
            let card_id = card.map(|c| c.id);
            out.push(Finding { file: file.into(), line, column, name: failing, card: card_id, suggestions });
        }
        // Nunca pula o interior de `(...)`, pois argumentos podem conter caminhos da std.
        i = steps
            .iter()
            .find_map(|s| if let Step::Call { open_idx, .. } = *s { Some(open_idx + 1) } else { None })
            .unwrap_or(end);
    }
    Ok(())
}

/// Tipos da std com métodos renomeados e um membro que só existe neles: é por
/// ele que se reconhece o tipo de quem chama.
const TYPE_MARKS: &[(&str, &str)] = &[
    ("Io.File", "writeStreamingAll"),
    ("Io.Dir", "createDirPath"),
    ("Io.Reader", "takeDelimiter"),
    ("Io.Writer", "splatByteAll"),
    ("process.Child", "request_resource_usage_statistics"),
];

/// Métodos que não existem mais em lugar nenhum da std e cujo nome quase não
/// deixa dúvida: acusados mesmo sem saber o tipo de quem chama.
const UNMISTAKABLE_METHODS: &[&str] = &[
    "readToEndAlloc", "readToEndAllocOptions", "preadAll", "pwriteAll", "getEndPos", "setEndPos",
    "seekFromEnd", "makeDir", "makePath", "makeOpenPath", "realpathAlloc", "openIterableDir",
    "readUntilDelimiterOrEof", "readUntilDelimiter", "readUntilDelimiterAlloc",
    "readUntilDelimiterOrEofAlloc", "streamUntilDelimiter", "readByte", "readNoEof", "readAllAlloc",
    "writeByteNTimes", "writeBytesNTimes", "spawnAndWait",
];

/// Nomes de `fn` do arquivo.
fn fn_names<'t, 'a>(tokens: &'t [Tok<'a>]) -> impl Iterator<Item = &'a str> + use<'t, 'a> {
    tokens.windows(2).filter_map(|w| (w[0].text == "fn" && w[1].kind == TokKind::Ident).then_some(w[1].text))
}

/// Nomes de `fn` definidos nos arquivos dados e nos que eles importam por
/// caminho relativo (`@import("x.zig")`), direta ou indiretamente.
fn project_fn_names(files: &[PathBuf]) -> HashSet<String> {
    let mut names = HashSet::new();
    walk_imports(files, |tokens| names.extend(fn_names(tokens).map(String::from)));
    names
}

/// Os arquivos dados e os que eles importam por caminho relativo, direta ou
/// indiretamente. Espera caminhos canônicos.
pub fn reachable_files(files: &[PathBuf]) -> HashSet<PathBuf> {
    walk_imports(files, |_| {})
}

/// O fonte importa algum módulo definido no `build.zig` (`@import("nome")`).
pub fn imports_module(src: &str) -> bool {
    tokenize(src).windows(3).any(|w| {
        let name = w[2].text.trim_matches('"');
        w[0].text == "@import" && w[1].text == "(" && w[2].kind == TokKind::Str
            && !matches!(name, "std" | "builtin" | "root") && !name.ends_with(".zig") && !name.ends_with(".zon")
    })
}

/// Percorre `files` e seus `@import("x.zig")`, passando os tokens de cada um
/// a `visit`; devolve todos os arquivos achados.
fn walk_imports(files: &[PathBuf], mut visit: impl FnMut(&[Tok<'_>])) -> HashSet<PathBuf> {
    let mut seen: HashSet<PathBuf> = files.iter().cloned().collect();
    let mut queue = files.to_vec();
    while let Some(path) = queue.pop() {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let src = decode(&bytes);
        let tokens = tokenize(&src);
        visit(&tokens);
        for w in tokens.windows(3).filter(|w| w[0].text == "@import" && w[1].text == "(") {
            let target = w[2].text.trim_matches('"');
            if !target.ends_with(".zig") { continue; }
            let Some(found) = path.parent().and_then(|d| std::fs::canonicalize(d.join(target)).ok()) else { continue };
            if seen.insert(found.clone()) { queue.push(found); }
        }
    }
    seen
}

/// Texto de quem chama o método no ponto `dot`, se for só nomes e pontos
/// (`w`, `self.file`); `None` para chamadas, índices e o resto.
fn simple_receiver<'a>(src: &'a str, tokens: &[Tok<'a>], dot: usize) -> Option<&'a str> {
    let mut first = dot.checked_sub(1)?;
    ident_at(tokens, first)?;
    while first >= 2 && tokens[first - 1].text == "." {
        ident_at(tokens, first - 2)?;
        first -= 2;
    }
    Some(&src[tokens[first].offset..tokens[dot].offset])
}

/// Métodos antigos chamados em valores (`file.readAll(...)`). O ZLS diz o tipo
/// de quem chama: se é um da std que perdeu o método, acusa. Sem o tipo (comum
/// em código antigo, em que nem `std.fs.cwd()` resolve), acusa só os nomes de
/// [`UNMISTAKABLE_METHODS`] que o projeto não define.
fn scan_methods(
    file: &str, src: &str, starts: &[usize], tokens: &[Tok<'_>],
    defined: &HashSet<String>, sess: &mut LspSession, out: &mut Vec<Finding>,
) -> Result<(), LspError> {
    let mut uri = None;
    // Membros de quem chama (`w`, `self.file`) já consultados na função atual.
    let mut known: HashMap<&str, Vec<CompletionItem>> = HashMap::new();
    for i in 1..tokens.len() {
        if tokens[i].text == "fn" { known.clear(); }
        if tokens[i].text != "." || tok_at(tokens, i + 2) != Some("(") { continue; }
        let Some(method) = ident_at(tokens, i + 1) else { continue };
        let candidates: Vec<_> = cards::old_methods().filter(|(m, ..)| *m == method).collect();
        // `.read(...)` sem nada antes é literal de enum ou união.
        let prev = tokens[i - 1];
        let is_value = matches!(prev.kind, TokKind::Ident | TokKind::QIdent) || matches!(prev.text, ")" | "]" | "}" | "*" | "?");
        // `mem.readInt(...)` é função da std, não método, e é muito comum.
        if candidates.is_empty() || !is_value || prev.text == "mem" { continue; }
        let (line, column) = line_col(starts, tokens[i].offset);
        // Documento em memória, fora da pasta do projeto: perto de um
        // build.zig o ZLS o executaria, e o scan não roda código do usuário.
        let uri = match &uri {
            Some(u) => u,
            None => uri.insert(sess.open_memory(src)?),
        };
        let (lsp_line, lsp_col) = lsp::byte_pos_to_utf16(src, line, column + 1);
        let fresh;
        let members = match simple_receiver(src, tokens, i) {
            Some(receiver) => match known.entry(receiver) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(sess.complete_at(uri, lsp_line, lsp_col)?),
            },
            None => {
                fresh = sess.complete_at(uri, lsp_line, lsp_col)?;
                &fresh
            }
        };
        let has = |name: &str| members.iter().any(|m| m.label == name);
        let card = if members.is_empty() {
            let clear = UNMISTAKABLE_METHODS.contains(&method) && !defined.contains(method);
            clear.then(|| candidates[0].2)
        } else if has(method) {
            None
        } else {
            let of_type = |ty: &str| TYPE_MARKS.iter().any(|(t, mark)| *t == ty && has(mark));
            candidates.iter().find(|(_, ty, _)| of_type(ty)).map(|(.., id)| *id)
        };
        if card.is_some() {
            let name = format!(".{method}(");
            out.push(Finding { file: file.into(), line, column, name, card, suggestions: Vec::new() });
        }
    }
    if let Some(uri) = uri { sess.did_close(&uri)?; }
    Ok(())
}

/// Verdadeiro quando `tokens[j]` está na posição de tipo de retorno de uma assinatura `fn`.
fn is_after_fn_header(tokens: &[Tok<'_>], mut j: usize) -> bool {
    if j > 0 && tokens[j - 1].text == "!" {
        j -= 1;
        if j > 0 && tokens[j - 1].text == "}" {
            let Some(o) = match_delim(tokens, j - 1, "{", "}", false) else { return false };
            j = if o > 0 && tokens[o - 1].text == "error" { o - 1 } else { o };
        } else {
            while j > 0 && (tokens[j - 1].kind == TokKind::Ident || tokens[j - 1].text == ".") { j -= 1; }
        }
    }
    while j > 0 && tokens[j - 1].text == ")" {
        let Some(o) = match_delim(tokens, j - 1, "(", ")", false) else { return false };
        if o > 0 && matches!(tokens[o - 1].text, "callconv" | "align" | "addrspace" | "linksection") {
            j = o - 1;
        } else {
            let anon = o >= 1 && tokens[o - 1].text == "fn";
            let named = o >= 2 && tokens[o - 1].kind == TokKind::Ident && tokens[o - 2].text == "fn";
            return anon || named;
        }
    }
    false
}

/// Quantos argumentos há entre os parênteses de uma chamada (vírgula final não
/// conta).
fn arg_count(inner: &[Tok<'_>]) -> usize {
    let mut depth = 0usize;
    let mut count = usize::from(!inner.is_empty());
    for (k, t) in inner.iter().enumerate() {
        match t.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "," if depth == 0 && k + 1 < inner.len() => count += 1,
            _ => {}
        }
    }
    count
}

/// Funções de `std.Build` que criam um `Step.Compile`.
const COMPILE_CTORS: &[&str] = &[
    "addExecutable", "addTest", "addLibrary", "addObject", "addStaticLibrary", "addSharedLibrary",
];

/// `const nome = b.addExecutable(...)` (ou outra de [`COMPILE_CTORS`]).
fn is_compile_step(tokens: &[Tok<'_>], name: &str, build_param: &str) -> bool {
    tokens.windows(6).any(|w| {
        matches!(w[0].text, "const" | "var") && w[1].text == name && w[2].text == "="
            && w[3].text == build_param && w[4].text == "." && COMPILE_CTORS.contains(&w[5].text)
    })
}

/// Avalia um padrão simbólico da Camada 2 na posição `i` dos tokens.
fn match_pattern(
    tokens: &[Tok<'_>], i: usize, pat: Pattern, fns: &HashSet<&str>, build_param: Option<&str>,
) -> Option<String> {
    let prev = i.checked_sub(1).map(|p| tokens[p]);
    let next = tokens.get(i + 1).copied();
    match pat {
        Pattern::Seq(seq) if tok_eq(tokens, i, seq) =>
            Some(seq.join(if seq[0] == "errdefer" { " " } else { "" })),
        Pattern::ArrayMult if tokens[i].text == "**" => {
            let (p, nx) = (prev?, next?);
            let p_val = matches!(p.kind, TokKind::Str | TokKind::Number | TokKind::QIdent)
                || (p.kind == TokKind::Ident && !NON_VAL_KW.contains(&p.text))
                || matches!(p.text, "}" | "]")
                || (p.text == ")" && !is_after_fn_header(tokens, i));
            let n_val = matches!(nx.kind, TokKind::Number | TokKind::Str | TokKind::Builtin | TokKind::QIdent)
                || (nx.kind == TokKind::Ident && !PTR_QUALS.contains(&nx.text))
                || matches!(nx.text, "(" | "-" | "~" | ".");
            (p_val && n_val).then(|| "**".into())
        }
        Pattern::VoidLiteral if tok_eq(tokens, i, &["void", "{", "}"]) =>
            (!is_after_fn_header(tokens, i)).then(|| "void{}".into()),
        Pattern::Keyword(kw) if tokens[i].kind == TokKind::Ident && tokens[i].text == kw => {
            let bad_prev = matches!(prev.map(|t| t.text), Some("." | "fn" | "const" | "var" | "error"));
            let ok_next = kw == "usingnamespace"
                || matches!(next.map(|t| t.kind), Some(TokKind::Ident | TokKind::Builtin));
            (!bad_prev && ok_next).then(|| kw.into())
        }
        Pattern::TypeInfoOldTag if tok_eq(tokens, i, &["@typeInfo", "("]) => {
            let close = match_delim(tokens, i + 1, "(", ")", true)?;
            let tag = ident_at(tokens, close + 2)?;
            (tok_at(tokens, close + 1) == Some(".") && OLD_TYPE_TAGS.contains(&tag))
                .then(|| format!("@typeInfo(...).{tag}"))
        }
        Pattern::BuiltinArgs(name, count) if tok_eq(tokens, i, &[name, "("]) => {
            let close = match_delim(tokens, i + 1, "(", ")", true)?;
            (arg_count(&tokens[i + 2..close]) == count).then(|| format!("{name} com {count} argumentos"))
        }
        Pattern::AsmClobberText if tokens[i].text == "asm" => {
            let open = i + 1 + usize::from(tok_at(tokens, i + 1) == Some("volatile"));
            let close = match_delim(tokens, open, "(", ")", true)?;
            let colon = (open..close).filter(|&k| tokens[k].text == ":").nth(2)?;
            let text = tokens.get(colon + 1).is_some_and(|t| t.kind == TokKind::Str);
            text.then(|| "clobber de asm em texto".into())
        }
        Pattern::ForIndex if tok_eq(tokens, i, &["for", "("]) => {
            let close = match_delim(tokens, i + 1, "(", ")", true)?;
            if tok_at(tokens, close + 1) != Some("|") { return None; }
            let end = capture_end(tokens, close + 1)?;
            if !tokens[close + 1..end].iter().any(|t| t.text == ",") { return None; }
            (arg_count(&tokens[i + 2..close]) == 1).then(|| "for (...) |x, i|".into())
        }
        Pattern::EmptyMethod(m) if !fns.contains(m) && tok_eq(tokens, i, &[".", m, "(", ")"]) =>
            Some(format!(".{m}()")),
        Pattern::BuildParamField(f) if prev.map(|t| t.text) != Some(".") => {
            let p = build_param?;
            tok_eq(tokens, i, &[p, ".", f]).then(|| format!("{p}.{f}"))
        }
        Pattern::BuildMethod(m) if build_param.is_some() && !fns.contains(m) =>
            tok_eq(tokens, i, &[".", m, "("]).then(|| format!(".{m}(")),
        Pattern::CompileMethod(m) if build_param.is_some() && tok_eq(tokens, i, &[".", m, "("]) => {
            // Só no próprio artefato: `exe.root_module.addIncludePath` é válido.
            let name = ident_at(tokens, i.checked_sub(1)?)?;
            if i >= 2 && tokens[i - 2].text == "." { return None; }
            is_compile_step(tokens, name, build_param?).then(|| format!(".{m}("))
        }
        Pattern::CompileOption(f) if build_param.is_some() && tok_eq(tokens, i, &[".", f, "="]) => {
            let mut depth = 0usize;
            let open = (0..i).rev().find(|&k| match tokens[k].text {
                ")" | "}" | "]" => { depth += 1; false }
                "(" | "{" | "[" if depth > 0 => { depth -= 1; false }
                "(" | "{" | "[" => true,
                _ => false,
            })?;
            let inside = open >= 3 && tok_eq(tokens, open - 2, &["(", ".", "{"]);
            (inside && COMPILE_CTORS.contains(&tokens[open - 3].text)).then(|| format!(".{f} ="))
        }
        Pattern::LazyPathLiteral if build_param.is_some() && tok_eq(tokens, i, &[".", "{", ".", "path", "="]) => {
            let text = tokens.get(i + 5).is_some_and(|t| t.kind == TokKind::Str);
            (text && matches!(tok_at(tokens, i + 6), Some("}" | ","))).then(|| ".{ .path = ... }".into())
        }
        Pattern::BuildField(f) if build_param.is_some() && tok_eq(tokens, i, &[".", f]) =>
            Some(format!(".{f}")),
        _ => None,
    }
}

/// Detecta o parâmetro de `fn build(X: *std.Build` (ou qualquer tipo em arquivo `build.zig`).
fn find_build_param<'a>(file: &str, tokens: &[Tok<'a>]) -> Option<&'a str> {
    let is_build_zig = Path::new(file).file_name().and_then(|n| n.to_str()) == Some("build.zig");
    (0..tokens.len()).find_map(|i| {
        if !tok_eq(tokens, i, &["fn", "build", "("]) { return None; }
        let param = ident_at(tokens, i + 3)?;
        let ok = (is_build_zig && tok_at(tokens, i + 4) == Some(":"))
            || tok_eq(tokens, i + 4, &[":", "*", "std", ".", "Build"]);
        ok.then_some(param)
    })
}

/// Camada 2: aplica `Card.patterns` e padrões extras sobre os tokens de um arquivo.
fn scan_layer2_tokens(file: &str, starts: &[usize], tokens: &[Tok<'_>], out: &mut Vec<Finding>) {
    let fns: HashSet<&str> = fn_names(tokens).collect();
    let build_param = find_build_param(file, tokens);
    let card_rules = cards::CARDS.iter().flat_map(|c| c.patterns.iter().map(move |&p| (Some(c.id), p)));
    let rules: Vec<_> = card_rules.chain(EXTRA_PATTERNS.iter().map(|&p| (None, p))).collect();
    for i in 0..tokens.len() {
        if matches!(tokens[i].kind, TokKind::Str | TokKind::Number | TokKind::QIdent) { continue; }
        for &(card, pat) in &rules {
            if let Some(name) = match_pattern(tokens, i, pat, &fns, build_param) {
                let (line, column) = line_col(starts, tokens[i].offset);
                out.push(Finding { file: file.into(), line, column, name, card, suggestions: Vec::new() });
            }
        }
    }
}

/// Fichas das sintaxes antigas (Camada 2) de um arquivo `.zig`, com a linha de
/// cada uma. Arquivo ilegível ou de outro tipo não traz nada.
pub fn cards_by_line(file: &Path) -> Vec<(u32, &'static str)> {
    if file.extension().is_none_or(|e| e != "zig") { return Vec::new(); }
    let Ok(bytes) = std::fs::read(file) else { return Vec::new() };
    let src = decode(&bytes);
    let mut found = Vec::new();
    scan_layer2_tokens(&file.display().to_string(), &line_starts(&src), &tokenize(&src), &mut found);
    found.into_iter().filter_map(|f| f.card.map(|c| (f.line, c))).collect()
}

/// Builtins que o Zig instalado não tem (ex.: `@intToEnum`). `valid` vazio
/// significa lista indisponível: não acusa nada.
fn scan_builtins(
    file: &str, starts: &[usize], tokens: &[Tok<'_>], valid: &[String], out: &mut Vec<Finding>,
) {
    if valid.is_empty() { return; }
    for t in tokens.iter().filter(|t| t.kind == TokKind::Builtin) {
        // Os `@c...` só existem dentro de `@cImport`, que já é acusado.
        if valid.iter().any(|v| v == t.text) || matches!(t.text, "@cInclude" | "@cDefine" | "@cUndef") {
            continue;
        }
        let card = search::extinct_card(t.text).map(|c| c.id);
        // Renomeado: o nome novo vale mesmo com ficha, que cobre vários de uma vez.
        let mut suggestions = if card.is_none() || search::renamed_builtin(t.text).is_some() {
            search::suggest_builtins(valid, t.text)
        } else {
            Vec::new()
        };
        suggestions.truncate(MAX_SUGGESTIONS);
        let (line, column) = line_col(starts, t.offset);
        out.push(Finding { file: file.into(), line, column, name: t.text.into(), card, suggestions });
    }
}

/// Tags antigas nos casos de `switch (@typeInfo(T)) { .Int => ... }`.
fn scan_typeinfo_switches(file: &str, starts: &[usize], tokens: &[Tok<'_>], out: &mut Vec<Finding>) {
    let card = cards::CARDS.iter().find(|c| c.patterns.contains(&Pattern::TypeInfoOldTag)).map(|c| c.id);
    for i in 0..tokens.len() {
        if !tok_eq(tokens, i, &["switch", "(", "@typeInfo", "("]) { continue; }
        let Some(close) = match_delim(tokens, i + 1, "(", ")", true) else { continue };
        // Só `switch (@typeInfo(T))`, sem nada depois da chamada.
        if match_delim(tokens, i + 3, "(", ")", true) != Some(close - 1) { continue; }
        let Some(end) = match_delim(tokens, close + 1, "{", "}", true) else { continue };
        let mut depth = 0usize;
        for j in close + 2..end {
            match tok_at(tokens, j) {
                Some("(" | "{" | "[") => depth += 1,
                Some(")" | "}" | "]") => depth = depth.saturating_sub(1),
                Some(".") if depth == 0 && matches!(tok_at(tokens, j - 1), Some("{" | "," | "}")) => {
                    let Some(tag) = ident_at(tokens, j + 1).filter(|t| OLD_TYPE_TAGS.contains(t)) else { continue };
                    if !matches!(tok_at(tokens, j + 2), Some("=>" | ",")) { continue; }
                    let (line, column) = line_col(starts, tokens[j].offset);
                    let name = format!("@typeInfo(...).{tag}");
                    out.push(Finding { file: file.into(), line, column, name, card, suggestions: Vec::new() });
                }
                _ => {}
            }
        }
    }
}

/// Palavras reservadas do Zig e tipos primitivos que não podem ser nomes.
const RESERVED: &[&str] = &[
    "addrspace", "align", "allowzero", "and", "anyframe", "anytype", "asm", "break", "callconv",
    "catch", "comptime", "const", "continue", "defer", "else", "enum", "errdefer", "error", "export",
    "extern", "fn", "for", "if", "inline", "linksection", "noalias", "noinline", "nosuspend", "opaque",
    "or", "orelse", "packed", "pub", "resume", "return", "struct", "suspend", "switch", "test",
    "threadlocal", "try", "union", "unreachable", "var", "volatile", "while", "_", "anyerror",
    "anyopaque", "bool", "comptime_float", "comptime_int", "false", "isize", "noreturn", "null",
    "true", "type", "undefined", "usize", "void", "f16", "f32", "f64", "f80", "f128",
];

/// Nome que pode ser dado a uma declaração sem aspas (`@"..."`).
pub fn is_valid_name(name: &str) -> bool {
    let int_type = name.strip_prefix(['i', 'u'])
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    !name.starts_with('@') && search::is_simple_name(name) && !int_type && !RESERVED.contains(&name)
}

/// Índice do token na posição base 1 dada (coluna em bytes).
fn token_at(src: &str, tokens: &[Tok<'_>], line: u32, column: u32) -> Option<usize> {
    let start = *line_starts(src).get(line.checked_sub(1)? as usize)?;
    let offset = start + column.checked_sub(1)? as usize;
    tokens.iter().position(|t| t.offset <= offset && offset < t.offset + t.text.len())
}

/// Identificador na posição dada.
pub fn ident_under(src: &str, line: u32, column: u32) -> Option<String> {
    let tokens = tokenize(src);
    ident_at(&tokens, token_at(src, &tokens, line, column)?).map(String::from)
}

/// Nome declarado no ponto que o ZLS dá como definição: o próprio nome ou, em
/// `const X = struct`, o começo do valor.
pub fn declared_name(src: &str, line: u32, column: u32) -> Option<String> {
    let tokens = tokenize(src);
    let i = token_at(src, &tokens, line, column)?;
    if i >= 3 && tok_at(&tokens, i - 1) == Some("=") && matches!(tok_at(&tokens, i - 3), Some("const" | "var")) {
        return ident_at(&tokens, i - 2).map(String::from);
    }
    ident_at(&tokens, i).filter(|n| !RESERVED.contains(n)).map(String::from)
}

/// Linha e coluna (base 1, em bytes) de cada identificador `name` do fonte.
pub fn ident_positions(src: &str, name: &str) -> Vec<(u32, u32)> {
    if !src.contains(name) { return Vec::new(); }
    let starts = line_starts(src);
    tokenize(src).iter()
        .filter(|t| t.kind == TokKind::Ident && t.text == name)
        .map(|t| line_col(&starts, t.offset))
        .collect()
}

/// Troca `old` por `new` nas posições dadas. `None` se alguma não tem `old`.
pub fn replace_idents(src: &str, spots: &[(u32, u32)], old: &str, new: &str) -> Option<String> {
    let starts = line_starts(src);
    let mut offsets = Vec::with_capacity(spots.len());
    for &(line, column) in spots {
        offsets.push(starts.get(line as usize - 1)? + column as usize - 1);
    }
    offsets.sort_unstable();
    let mut out = String::with_capacity(src.len());
    let mut last = 0;
    for o in offsets {
        if !src.get(o..)?.starts_with(old) { return None; }
        out.push_str(src.get(last..o)?);
        out.push_str(new);
        last = o + old.len();
    }
    out.push_str(&src[last..]);
    Some(out)
}

/// Arquivos `.zig` de uma pasta, com as mesmas regras do `scan`.
pub fn zig_files(dir: &Path) -> Result<Vec<PathBuf>, ScanError> {
    let mut files = Vec::new();
    collect_zig_dir(dir, &mut files)?;
    Ok(files)
}

/// Coleta `.zig` em `dir` sem seguir links simbólicos e ignorando `.*`, `zig-out` e `zig-pkg`.
fn collect_zig_dir(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ScanError> {
    let err = |e: std::io::Error| ScanError::Io(format!("Falha ao ler {}: {e}", dir.display()));
    for entry in std::fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let ft = entry.file_type().map_err(err)?;
        if ft.is_symlink() { continue; }
        let path = entry.path();
        if ft.is_dir() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if !s.starts_with('.') && s != "zig-out" && s != "zig-pkg" { collect_zig_dir(&path, out)?; }
        } else if ft.is_file() && path.extension().is_some_and(|e| e == "zig") {
            out.push(path);
        }
    }
    Ok(())
}

/// Varre arquivo `.zig` ou pasta (Camada 1 + Camada 2) em uma única sessão ZLS.
pub fn scan_path(tc: &Toolchain, target: &str) -> Result<ScanReport, ScanError> {
    let path = Path::new(target);
    let meta = std::fs::metadata(path).map_err(|_| ScanError::NotFound(target.into()))?;
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut files = Vec::new();
    if meta.is_file() {
        files.push(canon);
    } else {
        collect_zig_dir(&canon, &mut files)?;
        files.sort();
    }
    let sess = LspSession::start(tc, &lsp::file_uri(&tc.root)).map_err(ScanError::Lsp)?;
    let mut zls = ZlsCache { sess, memo: HashMap::new() };
    let builtins = search::builtin_names(tc);
    let defined = project_fn_names(&files);
    let mut findings = Vec::new();
    let mut truncated = false;
    for p in &files {
        let bytes = std::fs::read(p)
            .map_err(|e| ScanError::Io(format!("Falha ao ler {}: {e}", p.display())))?;
        let src = decode(&bytes);
        let file_str = p.display().to_string();
        let starts = line_starts(&src);
        let tokens = tokenize(&src);
        let mut local = Vec::new();
        scan_layer1(&file_str, &src, &starts, &tokens, &mut zls, &mut local).map_err(ScanError::Lsp)?;
        scan_methods(&file_str, &src, &starts, &tokens, &defined, &mut zls.sess, &mut local)
            .map_err(ScanError::Lsp)?;
        scan_layer2_tokens(&file_str, &starts, &tokens, &mut local);
        scan_typeinfo_switches(&file_str, &starts, &tokens, &mut local);
        scan_builtins(&file_str, &starts, &tokens, &builtins, &mut local);
        local.sort_by(|a, b| (a.line, a.column, &a.name).cmp(&(b.line, b.column, &b.name)));
        local.dedup_by(|a, b| (a.line, a.column, &a.name) == (b.line, b.column, &b.name));
        let room = MAX_FINDINGS - findings.len();
        truncated = local.len() > room;
        findings.extend(local.into_iter().take(room));
        if truncated { break; }
    }
    zls.sess.close();
    let mut seen = HashSet::new();
    let cited = findings.iter().filter_map(|f| f.card).filter(|id| seen.insert(*id))
        .filter_map(|id| cards::CARDS.iter().find(|c| c.id == id))
        .collect();
    Ok(ScanReport { files: files.len(), findings, cards: cited, truncated })
}

/// CLI `scan`: JSON compacto; sai 0 sem achados, 1 com achados/erro, 2 ausente, 37 sem ZLS.
pub fn run(target: &str) -> ExitCode {
    if !Path::new(target).exists() {
        eprintln!("Arquivo ou pasta não encontrado: {target}");
        return ExitCode::from(2);
    }
    let tc = match Toolchain::require() { Ok(tc) => tc, Err(code) => return code };
    let Ok(report) = scan_path(&tc, target).inspect_err(|e| eprintln!("{e}")) else {
        return ExitCode::FAILURE;
    };
    let Ok(json) = serde_json::to_string(&report).inspect_err(|e| eprintln!("Erro JSON: {e}")) else {
        return ExitCode::FAILURE;
    };
    println!("{json}");
    if report.findings.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_layer2_source(file: &str, src: &str) -> Vec<Finding> {
        let starts = line_starts(src);
        let tokens = tokenize(src);
        let mut out = Vec::new();
        scan_layer2_tokens(file, &starts, &tokens, &mut out);
        out
    }

    fn real_tc() -> Option<Toolchain> {
        let root = crate::toolchain::test_home();
        let tc = Toolchain::resolve(Some(&root), Path::new("/"));
        (tc.zig.is_file() && tc.zls.is_file()).then_some(tc)
    }

    #[test]
    fn camada_2_ignora_comentarios_textos_e_formas_validas() {
        let src = r#"
const std = @import("std");
// @cImport @Type @fence usingnamespace void{} errdefer |e| ** async foo await bar
const s1 = "@cImport @Type @fence usingnamespace void{} .Monotonic callconv(.C) std.SinglyLinkedList(";
const s2 =
    \\ errdefer |e| usingnamespace @fence
;
const ch = '\'';
fn f() void {}
fn g() !void {}
fn h() callconv(.c) void {}
fn ptr_ptr(x: **u8) **std.atomic.Value(u32) { _ = x; unreachable; }
fn ok_async(init: std.process.Init) void {
    var fut = init.io.async(f, .{});
    fut.await(init.io);
}
pub fn main() void {
    errdefer f();
    const x: void = {};
    _ = x;
    _ = @typeInfo(u8).int;
    _ = @TypeOf(x);
}
"#;
        let found = scan_layer2_source("ok.zig", src);
        assert!(found.is_empty(), "falsos positivos: {found:?}");
    }

    #[test]
    fn builtins_extintos_e_tags_em_switch_de_typeinfo() {
        let src = r#"
fn f(comptime T: type) void {
    switch (@typeInfo(T)) {
        .Int, .Float => |x| g(.Enum, x),
        .@"struct" => {},
        .Pointer => {},
        else => {},
    }
    switch (outro) { .Int => {}, else => {} }
    _ = @intToEnum(T, @intCast(1));
    const s = "@boolToInt";
    _ = s; // @maximum
}
"#;
        let tokens = tokenize(src);
        let starts = line_starts(src);
        let mut out = Vec::new();
        scan_typeinfo_switches("a.zig", &starts, &tokens, &mut out);
        let vistos: Vec<_> = out.iter().map(|f| (f.line, f.name.as_str(), f.card)).collect();
        let card = Some("type-info");
        assert_eq!(
            vistos,
            vec![(4, "@typeInfo(...).Int", card), (4, "@typeInfo(...).Float", card), (6, "@typeInfo(...).Pointer", card)]
        );

        let valid = ["@intCast", "@typeInfo", "@fromBackingInt"].map(String::from);
        let mut out = Vec::new();
        scan_builtins("a.zig", &starts, &tokens, &valid, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!((out[0].line, out[0].name.as_str()), (10, "@intToEnum"));
        assert_eq!(out[0].suggestions, vec!["@fromBackingInt"]);
        let mut out = Vec::new();
        scan_builtins("a.zig", &starts, &tokens, &[], &mut out);
        assert!(out.is_empty(), "sem a lista, não acusa nada");
    }

    #[test]
    fn camada_2_pega_todos_padroes_e_respeita_fn_local_e_build() {
        let src = r#"
const std = @import("std");
usingnamespace std;
fn f() !void {
    errdefer |e| _ = e;
    const a = [_]u8{1} ** 3;
    const c = @cImport(@cInclude("a.h"));
    const T = @Type(.{});
    @fence(.seq_cst);
    const v = void{};
    var fr = async f();
    _ = await fr;
    _ = .Monotonic;
    _ = .SeqCst;
    _ = .Acquire;
    _ = .Release;
    _ = .AcqRel;
    _ = @typeInfo(u8).Int;
    _ = std.SinglyLinkedList(u8){};
    _ = std.DoublyLinkedList(u8){};
    _ = std.StaticBitSet(8).initEmpty();
    _ = std.StaticBitSet(8).initFull();
    _ = .{ a, c, T, v };
}
export fn cb() callconv(.C) void {}
// Fora de build.zig: não deve acusar padrões de build.
fn fora(b: anytype) void {
    _ = b.args;
    _ = b.graph.env_map;
    b.linkLibC();
    b.addStaticLibrary(.{});
    b.addSharedLibrary(.{});
}
"#;
        let found = scan_layer2_source("old.zig", src);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        for expected in [
            "usingnamespace",
            "errdefer |",
            "**",
            "@cImport",
            "@Type",
            "@fence",
            "void{}",
            "async",
            "await",
            ".Monotonic",
            ".SeqCst",
            ".Acquire",
            ".Release",
            ".AcqRel",
            "@typeInfo(...).Int",
            "std.SinglyLinkedList(",
            "std.DoublyLinkedList(",
            ".initEmpty()",
            ".initFull()",
            "callconv(.C)",
        ] {
            assert!(names.contains(&expected), "faltou {expected} em {names:?}");
        }
        assert!(
            !names.iter().any(|n| {
                n.contains("args")
                    || n.contains("env_map")
                    || n.contains("linkLibC")
                    || n.contains("Library")
            }),
            "padrão de build acusou fora de fn build: {names:?}"
        );
        assert_eq!(found.iter().find(|f| f.name == "@fence").unwrap().card, None);
        assert_eq!(
            found.iter().find(|f| f.name == "usingnamespace").unwrap().card,
            Some("usingnamespace")
        );

        // `for` com índice: só o formato antigo, de um operando, é acusado.
        let for_src = "fn f(a: []u8, b: []u8) void {\n\
            for (a) |x, i| {}\n\
            for (g(a, b)) |*x, i| {}\n\
            for (a, 0..) |x, i| {}\n\
            for (a, b) |x, y| {}\n\
            for (g(a, b)) |x| {}\n\
            for (a) |x| h(x, 1);\n}\n";
        let linhas: Vec<u32> = scan_layer2_source("for.zig", for_src).iter().map(|f| f.line).collect();
        assert_eq!(linhas, [2, 3]);

        // Padrão de método não acusa se o próprio arquivo define a função.
        let local_fn =
            "const X = struct { fn initEmpty() void {} fn go() void { X.initEmpty(); } };\n";
        assert!(scan_layer2_source("local.zig", local_fn).is_empty());

        // Em build.zig com tipo abreviado (*B ou *Build), aceita qualquer tipo no parâmetro.
        let build_src = r#"
const std = @import("std");
const B = std.Build;
pub fn build(builder: *B) void {
    if (builder.args) |_| {}
    _ = builder.graph.env_map;
    exe.linkLibC();
    _ = builder.addStaticLibrary(.{});
    _ = builder.addSharedLibrary(.{});
    exe.root_module.addIncludePath(builder.path("."));
    exe.root_module.addCSourceFile(.{ .file = builder.path("a.c") });
    exe.root_module.linkSystemLibrary("m", .{});
}
"#;
        let bf = scan_layer2_source("/proj/build.zig", build_src);
        let bnames: Vec<&str> = bf.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            bnames,
            vec![
                "builder.args",
                ".env_map",
                ".linkLibC(",
                ".addStaticLibrary(",
                ".addSharedLibrary("
            ]
        );
        // Em arquivo que NÃO se chama build.zig, `fn build(x: *B)` não ativa padrões de build.
        assert!(scan_layer2_source("/proj/outro.zig", build_src).is_empty());
    }

    #[test]
    fn camada_2_sobre_lib_std_inteira() {
        let std_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("toolchain/zig-0.17.1/lib/std");
        if !std_dir.is_dir() {
            return;
        }
        let mut files = Vec::new();
        collect_zig_dir(&std_dir, &mut files).unwrap();
        files.sort();
        assert!(files.len() > 400, "poucos arquivos em lib/std: {}", files.len());
        let mut hits = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap();
            let rel = f.strip_prefix(&std_dir).unwrap().display().to_string();
            for finding in scan_layer2_source(&rel, &src) {
                hits.push(format!(
                    "{}:{}:{} {} ({:?})",
                    finding.file, finding.line, finding.column, finding.name, finding.card
                ));
            }
        }
        // A própria lib/std do Zig 0.17.1 tem 4 usos reais de `@typeInfo(...).Int`
        // em código morto (`fn montgomeryReduce`, nunca chamada) em ml_dsa.zig e ml_kem.zig;
        // nenhum outro arquivo/padrão pode acusar.
        const CODIGO_MORTO_STD_0_17_1: &[&str] = &[
            "crypto/ml_dsa.zig:3502:43 @typeInfo(...).Int (Some(\"type-info\"))",
            "crypto/ml_dsa.zig:3503:41 @typeInfo(...).Int (Some(\"type-info\"))",
            "crypto/ml_kem.zig:1901:43 @typeInfo(...).Int (Some(\"type-info\"))",
            "crypto/ml_kem.zig:1902:41 @typeInfo(...).Int (Some(\"type-info\"))",
        ];
        assert_eq!(
            hits,
            CODIGO_MORTO_STD_0_17_1,
            "Camada 2 acusou achados inesperados em lib/std:\n{}",
            hits.join("\n")
        );
    }

    #[test]
    fn camada_1_sobre_process_dir_e_json_da_std() {
        let Some(tc) = real_tc() else {
            return;
        };
        let std_dir = tc.zig.parent().unwrap().join("lib/std");
        for rel in ["process.zig", "Io/Dir.zig", "json.zig"] {
            let target = std_dir.join(rel);
            let report = scan_path(&tc, target.to_str().unwrap()).unwrap();
            assert_eq!(report.files, 1);
            assert!(
                report.findings.is_empty(),
                "achados em {rel}: {:?}",
                report.findings
            );
        }
    }

    /// Fichas cujo `before` não pode ser identificado estaticamente pelo `scan`.
    const FICHAS_SEM_SCAN: &[(&str, &str)] = &[
        ("fs-makepath", "makePath é método do retorno de std.fs.cwd() (o scan acusa fs-cwd)"),
        ("fs-read-file-alloc", "readFileAlloc ainda existe com outra assinatura (o scan acusa fs-cwd)"),
        ("http-client", "erro é campo .io faltando na literal de struct, sem API extinta no texto"),
        ("build-zon-fingerprint", "mudança está em build.zig.zon, não em arquivo .zig"),
        ("build-zon-name", "mudança está em build.zig.zon, não em arquivo .zig"),
        ("fn-ponteiro", "o erro depende do tipo da variável, não de um nome extinto"),
        ("packed-union", "erro depende do @bitSizeOf dos campos da packed union"),
    ];

    /// Método antigo é acusado pelo tipo de quem chama; método do usuário e
    /// método que ainda existe, não. O build.zig do projeto nunca é executado.
    #[test]
    fn metodos_antigos_pelo_tipo_de_quem_chama() {
        let Some(tc) = real_tc() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("anvil-scan-metodos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = r#"const std = @import("std");
const outro = @import("outro.zig");
const Meu = struct { pub fn readAll(_: Meu) void {} };
fn f(io: std.Io, file: std.Io.File, d: std.Io.Dir, w: *std.Io.Writer, x: anytype, y: anytype) !void {
    var b: [9]u8 = undefined;
    _ = "ção"; _ = try file.readAll(&b);
    try file.writeAll("x");
    var fr = file.reader(io, &b); _ = try fr.interface.readByte();
    try d.makeDir("x");
    try w.writeByteNTimes(1, 2);
    const velho = try std.fs.cwd().openFile("a", .{}); _ = try velho.readToEndAlloc(1);
    _ = x.getEndPos();
    try w.writeAll("x");
    (Meu{}).readAll();
    _ = (outro.Leitor{}).readByte();
    _ = try y.writeAll(x.readAll());
    const e: union(enum) { read: u8 } = .{ .read = (1) }; _ = e;
}
"#;
        std::fs::write(dir.join("main.zig"), src).unwrap();
        std::fs::write(dir.join("outro.zig"), "pub const Leitor = struct { pub fn readByte(_: Leitor) u8 { return 1; } };\n").unwrap();
        let marca = dir.join("executou");
        let build = format!(
            "const std = @import(\"std\");\npub fn build(b: *std.Build) void {{\n    _ = b.run(&.{{ \"touch\", \"{}\" }});\n}}\n",
            marca.display()
        );
        std::fs::write(dir.join("build.zig"), build).unwrap();

        // Arquivo avulso: a função do usuário é achada pelo @import.
        let rep = scan_path(&tc, dir.join("main.zig").to_str().unwrap()).unwrap();
        let achados: Vec<_> =
            rep.findings.iter().map(|f| (f.line, f.name.as_str(), f.card.unwrap_or(""))).collect();
        assert_eq!(
            achados,
            [
                (6, ".readAll(", "fs-file-read"),
                (7, ".writeAll(", "fs-file-write"),
                (8, ".readByte(", "reader-writer-metodos"),
                (9, ".makeDir(", "dir-metodos"),
                (10, ".writeByteNTimes(", "reader-writer-metodos"),
                (11, "std.fs.cwd", "fs-cwd"),
                (11, ".readToEndAlloc(", "fs-file-read"),
                (12, ".getEndPos(", "fs-file-read"),
            ]
        );
        assert!(!marca.exists(), "o scan executou o build.zig");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_mantem_as_colunas_de_arquivo_fora_de_utf8() {
        assert_eq!(decode("ação".as_bytes()), "ação");
        assert_eq!(decode(b"a\xe9\xffb\xf0\x9f"), "a??b??");
    }

    /// As tabelas precisam acompanhar a std instalada e as fichas.
    #[test]
    fn tabelas_de_metodos_batem_com_a_std_e_as_fichas() {
        for name in UNMISTAKABLE_METHODS {
            assert!(cards::old_methods().any(|(m, ..)| m == *name), "{name} sem ficha");
        }
        for (method, ty, _) in cards::old_methods() {
            assert!(TYPE_MARKS.iter().any(|(t, _)| *t == ty), "{method}: tipo {ty} sem marca");
        }
        let Some(tc) = real_tc() else {
            return;
        };
        let mut files = Vec::new();
        collect_zig_dir(&tc.zig.parent().unwrap().join("lib/std"), &mut files).unwrap();
        let std_fns = project_fn_names(&files);
        for name in UNMISTAKABLE_METHODS {
            assert!(!std_fns.contains(*name), "{name} voltou a existir na std");
        }
        for (_, mark) in TYPE_MARKS {
            let field = *mark == "request_resource_usage_statistics";
            assert!(field || std_fns.contains(*mark), "marca {mark} sumiu da std");
        }
    }

    #[test]
    fn cada_ficha_com_padrao_ou_std_acha_before_e_nao_acha_after() {
        let Some(tc) = real_tc() else {
            return;
        };
        let base = std::env::temp_dir().join(format!("anvil-scan-cards-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let before_dir = base.join("before");
        let after_dir = base.join("after");
        for card in cards::CARDS {
            for (root, main_src, extras) in [
                (&before_dir, card.before, card.extra_before),
                (&after_dir, card.after, card.extra_after),
            ] {
                let d = root.join(card.id);
                std::fs::create_dir_all(&d).unwrap();
                let main_name = if card.kind == cards::Kind::Build {
                    "build.zig"
                } else {
                    "main.zig"
                };
                std::fs::write(d.join(main_name), main_src).unwrap();
                for (name, content) in extras {
                    if name.ends_with(".zig") {
                        std::fs::write(d.join(name), content).unwrap();
                    }
                }
            }
        }
        let rep_before = scan_path(&tc, before_dir.to_str().unwrap()).unwrap();
        assert!(
            !rep_before.truncated,
            "before truncou em {} achados",
            rep_before.findings.len()
        );
        for card in cards::CARDS {
            let prefix = format!("{}/", before_dir.join(card.id).display());
            let own = rep_before
                .findings
                .iter()
                .any(|f| f.file.starts_with(&prefix) && f.card == Some(card.id));
            if let Some((_, motivo)) = FICHAS_SEM_SCAN.iter().find(|(id, _)| *id == card.id) {
                assert!(!motivo.is_empty());
                assert!(!own, "ficha {} está em FICHAS_SEM_SCAN mas foi achada!", card.id);
            } else {
                assert!(
                    own,
                    "scan do before não achou a própria ficha {} (achados: {:?})",
                    card.id,
                    rep_before
                        .findings
                        .iter()
                        .filter(|f| f.file.starts_with(&prefix))
                        .collect::<Vec<_>>()
                );
            }
        }
        let rep_after = scan_path(&tc, after_dir.to_str().unwrap()).unwrap();
        assert!(
            rep_after.findings.is_empty(),
            "scan do after acusou falso positivo: {:?}",
            rep_after.findings
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn genericos_apelidos_import_direto_e_ou_bit_a_bit() {
        let Some(tc) = real_tc() else {
            return;
        };
        let file = std::env::temp_dir().join(format!("anvil-scan-gen-{}.zig", std::process::id()));
        std::fs::write(
            &file,
            concat!(
                "const std = @import(\"std\");\n",
                "const ArrayList = std.ArrayList;\n",
                "const Lista = std.ArrayList(u8);\n",
                "const ws2_32 = std.os.windows.ws2_32;\n",
                "pub fn main() !void {\n",
                "    const gpa = std.heap.page_allocator;\n",
                "    _ = std.ArrayList(Item).init(gpa);\n",
                "    _ = ArrayList(u8).init(gpa);\n",
                "    _ = Lista.init(gpa);\n",
                "    _ = std.PriorityQueue(u8, void, menor).init(gpa, {});\n",
                "    _ = std.PriorityDequeue(u8, void, menor).init(gpa, {});\n",
                "    _ = std.Deque(T).naoExisteAnvil;\n",
                "    _ = @import(\"std\").mem.split(u8, \"a b\", \" \");\n",
                "    // Válidos: não podem ser acusados.\n",
                "    _ = std.AutoHashMap(u32, void).init(gpa);\n",
                "    _ = std.AutoHashMap(u32, []const u8).init(gpa);\n",
                "    _ = std.heap.ArenaAllocator.init(gpa);\n",
                "    // OU bit a bit após `)` não é captura: ws2_32 continua sendo seguido.\n",
                "    const mask = (1) | ws2_32.POLL | ws2_32.IOCPARM_MASK;\n",
                "    _ = mask;\n",
                "}\n",
            ),
        )
        .unwrap();
        let rep = scan_path(&tc, file.to_str().unwrap()).unwrap();
        let summary: Vec<(&str, Option<&str>)> = rep
            .findings
            .iter()
            .map(|f| (f.name.as_str(), f.card))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("std.ArrayList(Item).init", Some("arraylist")),
                ("std.ArrayList(u8).init", Some("arraylist")),
                ("std.ArrayList(u8).init", Some("arraylist")),
                ("std.PriorityQueue(u8, void, menor).init", Some("pqueue")),
                ("std.PriorityDequeue(u8, void, menor).init", Some("pqueue")),
                ("std.Deque(T).naoExisteAnvil", None),
                ("std.mem.split", Some("mem-split")),
                ("std.os.windows.ws2_32.POLL", None),
                ("std.os.windows.ws2_32.IOCPARM_MASK", None),
            ],
            "achados: {summary:?}"
        );
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn apelido_redefinido_subpastas_sugestoes_e_getstdin() {
        let Some(tc) = real_tc() else {
            return;
        };
        let base = std::env::temp_dir().join(format!("anvil-scan-misc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::create_dir_all(base.join(".oculta")).unwrap();
        std::fs::create_dir_all(base.join("zig-out")).unwrap();
        std::fs::create_dir_all(base.join("zig-pkg")).unwrap();
        std::fs::write(base.join(".oculta/ign.zig"), "const x = @cImport(\"\");\n").unwrap();
        std::fs::write(base.join("zig-out/ign.zig"), "const x = @cImport(\"\");\n").unwrap();
        std::fs::write(base.join("zig-pkg/ign.zig"), "const x = @cImport(\"\");\n").unwrap();
        let ext = std::env::temp_dir().join(format!("anvil-scan-sym-{}.zig", std::process::id()));
        std::fs::write(&ext, "const x = @cImport(\"\");\n").unwrap();
        std::os::unix::fs::symlink(&ext, base.join("link.zig")).unwrap();

        std::fs::write(
            base.join("a.zig"),
            concat!(
                "const std = @import(\"std\");\n",
                "const fs = std.fs;\n",
                "const mem = std.mem;\n",
                "const time = std.time;\n",
                "fn com_param(fs: anytype) void { _ = fs.cwd(); }\n",
                "fn com_var() void { var mem: u8 = 0; _ = mem.split; }\n",
                "fn com_cap(x: ?u8) void { if (x) |time| { _ = time.Timer; } }\n",
                "pub fn main() !void {\n",
                "    _ = std.io.getStdIn();\n",
                "    _ = std.process.Initt;\n",
                "}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            base.join("sub/b.zig"),
            "const std = @import(\"std\");\nconst m = std.mem;\nfn f() void { _ = m.trimLeft; }\n",
        )
        .unwrap();

        let rep = scan_path(&tc, base.to_str().unwrap()).unwrap();
        assert_eq!(rep.files, 2, "deveria contar só a.zig e sub/b.zig: {:?}", rep.findings);
        assert_eq!(rep.findings.len(), 3, "achados: {:?}", rep.findings);
        let f_in = rep.findings.iter().find(|f| f.name == "std.io").unwrap();
        assert_eq!(f_in.card, Some("stdin-read"));
        assert!(f_in.suggestions.is_empty());
        assert_eq!(f_in.line, 9);
        let f_typo = rep.findings.iter().find(|f| f.name == "std.process.Initt").unwrap();
        assert_eq!(f_typo.card, None);
        assert!(f_typo.suggestions.contains(&"Init".to_string()));
        assert!(f_typo.suggestions.len() <= 3);
        let f_trim = rep.findings.iter().find(|f| f.name == "std.mem.trimLeft").unwrap();
        assert_eq!(f_trim.card, Some("mem-trim"));
        assert!(f_trim.file.ends_with("sub/b.zig"));
        assert!(matches!(
            scan_path(&tc, "/nao-existe-anvil-scan"),
            Err(ScanError::NotFound(_))
        ));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_file(&ext);
    }

    #[test]
    fn truncamento_em_200_achados_e_ficha_unica_no_json() {
        let Some(tc) = real_tc() else {
            return;
        };
        let file = std::env::temp_dir().join(format!("anvil-scan-trunc-{}.zig", std::process::id()));
        let mut src = String::from("const std = @import(\"std\");\npub fn main() void {\n");
        for _ in 0..205 {
            src.push_str("    @fence(.seq_cst);\n");
        }
        src.push_str("}\n");
        std::fs::write(&file, src).unwrap();
        let rep = scan_path(&tc, file.to_str().unwrap()).unwrap();
        assert_eq!(rep.findings.len(), MAX_FINDINGS);
        assert!(rep.truncated);
        let _ = std::fs::remove_file(&file);

        let dup = std::env::temp_dir().join(format!("anvil-scan-dup-{}.zig", std::process::id()));
        std::fs::write(
            &dup,
            concat!(
                "const std = @import(\"std\");\n",
                "pub fn main() void {\n",
                "    _ = std.fs.cwd;\n",
                "    _ = std.fs.cwd;\n",
                "    _ = std.fs.cwd;\n",
                "}\n",
            ),
        )
        .unwrap();
        let rep = scan_path(&tc, dup.to_str().unwrap()).unwrap();
        assert_eq!(rep.findings.len(), 3);
        assert_eq!(rep.cards.len(), 1);
        assert_eq!(rep.cards[0].id, "fs-cwd");
        let val = serde_json::to_value(&rep).unwrap();
        assert!(val["findings"][0].get("suggestions").is_none());
        let _ = std::fs::remove_file(&dup);
    }

    fn check_deprecated_chain(
        origin: &str,
        mut path: String,
        steps: &[Step<'_>],
        zls: &mut ZlsCache,
        checked: &mut HashSet<String>,
        deprecated: &mut Vec<String>,
    ) {
        for (idx, step) in steps.iter().enumerate() {
            match *step {
                Step::Call { args, .. } => {
                    if !zls.is_type_fn(&path).unwrap() {
                        break;
                    }
                    path.push_str(args);
                }
                Step::Field { name: seg, .. } => {
                    let items = zls.members(&path).unwrap();
                    let Some(found) = items.iter().find(|it| it.label == seg) else {
                        break;
                    };
                    let full = format!("{path}.{seg}");
                    checked.insert(full.clone());
                    if let Some(doc) = found.documentation.as_deref() {
                        if lsp::is_deprecated_doc(doc) {
                            let summary = lsp::first_sentence(doc, 120);
                            deprecated.push(format!("{origin}: {full} ({summary})"));
                        }
                    }
                    let next_call = matches!(steps.get(idx + 1), Some(Step::Call { .. }));
                    let stop = lsp::is_fn_item(found) && !(lsp::is_type_fn_item(found) && next_call);
                    path = full;
                    if stop {
                        break;
                    }
                }
            }
        }
    }

    fn check_zig_source_deprecated(
        origin: &str,
        src: &str,
        zls: &mut ZlsCache,
        checked: &mut HashSet<String>,
        deprecated: &mut Vec<String>,
    ) {
        let tokens = tokenize(src);
        let (aliases, redefined) = extract_aliases(src, &tokens, zls).unwrap();
        let mut i = 0;
        while i < tokens.len() {
            let t = tokens[i];
            let prev = i.checked_sub(1).and_then(|p| tok_at(&tokens, p));
            let (base, chain_start) = if is_std_import_at(&tokens, i) {
                ("std".to_string(), i + 4)
            } else if t.kind == TokKind::Ident
                && !matches!(prev, Some("." | "const" | "var" | "fn" | "error"))
                && aliases.contains_key(t.text)
                && !redefined.contains(t.text)
            {
                (aliases[t.text].clone(), i + 1)
            } else {
                i += 1;
                continue;
            };
            let (end, steps) = parse_chain(src, &tokens, chain_start);
            if steps.is_empty() {
                i = chain_start;
                continue;
            }
            check_deprecated_chain(origin, base, &steps, zls, checked, deprecated);
            i = steps
                .iter()
                .find_map(|s| match *s {
                    Step::Call { open_idx, .. } => Some(open_idx + 1),
                    _ => None,
                })
                .unwrap_or(end);
        }
    }

    /// Todo caminho `std.*` do lado novo de todas as fichas e do guia
    /// (`INSTRUCTIONS`) é consultado no ZLS numa única sessão: nenhum pode
    /// ter documentação começando com "Deprecated".
    #[test]
    fn nenhum_caminho_std_das_fichas_ou_do_guia_esta_descontinuado() {
        let Some(tc) = real_tc() else {
            return;
        };
        let sess = LspSession::start(&tc, &lsp::file_uri(&tc.root)).unwrap();
        let mut zls = ZlsCache { sess, memo: HashMap::new() };
        let mut checked = HashSet::new();
        let mut deprecated = Vec::new();

        for card in cards::CARDS {
            let origin = format!("ficha {}", card.id);
            check_zig_source_deprecated(&origin, card.after, &mut zls, &mut checked, &mut deprecated);
            for (name, content) in card.extra_after {
                if name.ends_with(".zig") {
                    let extra_origin = format!("ficha {} ({name})", card.id);
                    check_zig_source_deprecated(
                        &extra_origin,
                        content,
                        &mut zls,
                        &mut checked,
                        &mut deprecated,
                    );
                }
            }
        }

        let guide = crate::mcp::INSTRUCTIONS;
        let bytes = guide.as_bytes();
        let mut pos = 0;
        while let Some(rel) = guide[pos..].find("std.") {
            let start = pos + rel;
            let prev_is_ident = start > 0
                && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
            if !prev_is_ident {
                let tail = &guide[start..];
                let toks = tokenize(tail);
                let (_, steps) = parse_chain(tail, &toks, 1);
                if !steps.is_empty() {
                    check_deprecated_chain(
                        "INSTRUCTIONS",
                        "std".to_string(),
                        &steps,
                        &mut zls,
                        &mut checked,
                        &mut deprecated,
                    );
                }
            }
            pos = start + 4;
        }
        zls.sess.close();

        assert!(
            checked.len() >= 60,
            "verificou poucos caminhos std.* ({}): {:?}",
            checked.len(),
            checked
        );
        assert!(
            deprecated.is_empty(),
            "caminhos std.* descontinuados encontrados:\n{}",
            deprecated.join("\n")
        );
    }
}

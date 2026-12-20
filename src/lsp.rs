// anvil-zig: modulo-verificado
//! Cliente LSP mínimo sobre stdio para o ZLS instalado.
//!
//! Suporta `hover` (sobre um arquivo no disco) e `members` (sobre documentos
//! em memória via `didOpen`, sem gravar nada no disco), dividindo a mesma
//! sessão LSP (`LspSession`: initialize → initialized → pedidos → shutdown →
//! exit). Posições seguem a convenção LSP: linha e coluna base 0, coluna em
//! unidades UTF-16.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cards::Card;
use crate::search;
use crate::toolchain::Toolchain;

/// Orçamento total de uma sessão LSP (partida do ZLS + análise).
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// Teto de caracteres para o resumo de documentação (primeira frase).
const DOC_SUMMARY_MAX_CHARS: usize = 120;
/// Quantidade máxima de membros filtrados para mostrar documentação completa.
const FULL_DOC_THRESHOLD: usize = 5;
/// Teto de sugestões parecidas quando um tipo não existe.
const MAX_MEMBER_SUGGESTIONS: usize = 5;

/// CompletionItemKind (LSP).
const KIND_METHOD: u64 = 2;
const KIND_FUNCTION: u64 = 3;
const KIND_CONSTRUCTOR: u64 = 4;
const KIND_FIELD: u64 = 5;

/// Falhas de uma sessão LSP ou consulta de membros.
#[derive(Debug)]
pub enum LspError {
    /// Falha de I/O (spawn do ZLS, leitura do arquivo, pipes).
    Io(String),
    /// O ZLS respondeu com erro ou fechou a conexão inesperadamente.
    Protocol(String),
    /// O ZLS não respondeu dentro do orçamento de tempo.
    Timeout,
    /// Argumento de tipo inválido (não começa com `std`, quebra de linha, `;`, etc.).
    InvalidType(String),
    /// Tipo ou caminho não existe na biblioteca padrão.
    NotFound(String),
}

impl std::fmt::Display for LspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LspError::Io(msg)
            | LspError::Protocol(msg)
            | LspError::InvalidType(msg)
            | LspError::NotFound(msg) => write!(f, "{msg}"),
            LspError::Timeout => write!(
                f,
                "ZLS não respondeu dentro de {} segundos.",
                SESSION_TIMEOUT.as_secs()
            ),
        }
    }
}

/// Item devolvido por `textDocument/completion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: Option<u64>,
    pub detail: Option<String>,
    pub documentation: Option<String>,
}

/// URI `file://` com percent-encoding dos bytes fora do conjunto seguro.
pub(crate) fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(*byte as char)
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// Escreve uma mensagem LSP com o cabeçalho Content-Length.
fn write_message(stdin: &mut impl Write, msg: &Value) -> std::io::Result<()> {
    let body = msg.to_string();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    stdin.flush()
}

/// Thread leitora: desenquadra mensagens LSP do stdout do ZLS e as envia
/// pelo canal. EOF ou quadro inválido encerram a thread (canal desconecta).
fn spawn_reader(stdout: std::process::ChildStdout) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut length: Option<usize> = None;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => return, // EOF
                    Ok(_) => {}
                    Err(_) => return,
                }
                let trimmed = line.trim_end();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((name, value)) = trimmed.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().ok();
                    }
                }
            }
            let Some(n) = length else { return };
            let mut body = vec![0u8; n];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            match serde_json::from_slice::<Value>(&body) {
                Ok(msg) => {
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });
    rx
}

/// Espera a resposta com o `id` dado, ignorando notificações e outras
/// mensagens. Respeita o prazo final da sessão.
fn wait_response(rx: &mpsc::Receiver<Value>, id: u64, deadline: Instant) -> Result<Value, LspError> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LspError::Timeout);
        }
        match rx.recv_timeout(remaining) {
            Ok(msg) => {
                if msg.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(err) = msg.get("error") {
                    let message = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("erro desconhecido");
                    return Err(LspError::Protocol(format!("ZLS respondeu com erro: {message}")));
                }
                return Ok(msg);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(LspError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(LspError::Protocol(
                    "ZLS fechou a saída antes de responder.".into(),
                ));
            }
        }
    }
}

/// Sessão ativa com o processo ZLS. O `Drop` garante que o processo filho é
/// encerrado e colhido mesmo em caso de erro ou timeout.
pub(crate) struct LspSession {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Value>,
    next_id: u64,
    doc_seq: u64,
    deadline: Instant,
    root_uri: String,
}

impl Drop for LspSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LspSession {
    /// Inicia o ZLS e executa o handshake LSP (`initialize` → `initialized`).
    pub(crate) fn start(tc: &Toolchain, root_uri: &str) -> Result<Self, LspError> {
        let mut child = Command::new(&tc.zls)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| LspError::Io(format!("Falha ao iniciar {}: {e}", tc.zls.display())))?;

        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(LspError::Io("Sem stdin do ZLS.".into()));
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(LspError::Io("Sem stdout do ZLS.".into()));
            }
        };

        let mut sess = Self {
            child,
            stdin,
            rx: spawn_reader(stdout),
            next_id: 1,
            doc_seq: 0,
            deadline: Instant::now() + SESSION_TIMEOUT,
            root_uri: root_uri.to_string(),
        };

        let zig_exe = tc.zig.display().to_string();
        sess.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": {
                        "completion": {
                            "completionItem": {
                                "documentationFormat": ["plaintext"]
                            }
                        }
                    }
                },
                "initializationOptions": { "zig_exe_path": zig_exe },
            }),
        )?;
        sess.notify("initialized", json!({}))?;
        Ok(sess)
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), LspError> {
        write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "method": method, "params": params}),
        )
        .map_err(|e| LspError::Io(format!("Falha ao falar com o ZLS: {e}")))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, LspError> {
        let id = self.next_id;
        self.next_id += 1;
        write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        )
        .map_err(|e| LspError::Io(format!("Falha ao falar com o ZLS: {e}")))?;
        wait_response(&self.rx, id, self.deadline)
    }

    fn did_open(&mut self, uri: &str, text: &str) -> Result<(), LspError> {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri, "languageId": "zig", "version": 1, "text": text,
                }
            }),
        )
    }

    fn did_close(&mut self, uri: &str) -> Result<(), LspError> {
        self.notify("textDocument/didClose", json!({"textDocument": {"uri": uri}}))
    }

    /// Abre um documento somente em memória (nada gravado no disco), pede
    /// `textDocument/completion` na posição dada e fecha o documento.
    fn complete_snippet(
        &mut self,
        text: &str,
        line: u32,
        character: u32,
    ) -> Result<Vec<CompletionItem>, LspError> {
        self.doc_seq += 1;
        let uri = format!("{}/anvil-zig-mem-{}.zig", self.root_uri.trim_end_matches('/'), self.doc_seq);
        self.did_open(&uri, text)?;
        let resp = self.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
            }),
        )?;
        let _ = self.did_close(&uri);
        Ok(parse_completion_items(&resp["result"]))
    }

    /// Consulta estática (A): membros de `expr.` em documento em memória.
    pub(crate) fn complete_static(&mut self, expr: &str) -> Result<Vec<CompletionItem>, LspError> {
        let text_a = format!("const std = @import(\"std\");\nconst x = {expr}.;\n");
        let col_a = ("const x = ".len() + expr.encode_utf16().count() + 1) as u32;
        self.complete_snippet(&text_a, 1, col_a)
    }

    /// Pede completions de um tipo/namespace nas duas posições (A = estáticos/
    /// namespace; B = campos/métodos de instância) na mesma sessão.
    fn complete_type(&mut self, type_expr: &str) -> Result<(Vec<CompletionItem>, Vec<CompletionItem>), LspError> {
        let items_a = self.complete_static(type_expr)?;

        let text_b = format!("const std = @import(\"std\");\nfn f(x: {type_expr}) void {{\n    x.;\n}}\n");
        let items_b = self.complete_snippet(&text_b, 2, 6)?;
        Ok((items_a, items_b))
    }

    /// Encerramento educado; falhas aqui não invalidam o resultado obtido.
    pub(crate) fn close(mut self) {
        let id = self.next_id;
        self.next_id += 1;
        let _ = write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": "shutdown", "params": null}),
        );
        let _ = wait_response(&self.rx, id, Instant::now() + Duration::from_secs(5));
        let _ = write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
        );
    }
}

/// Extrai o texto de `result.contents` (string, MarkupContent ou lista).
fn hover_text(result: &Value) -> String {
    fn one(contents: &Value) -> String {
        match contents {
            Value::String(s) => s.clone(),
            Value::Object(_) => contents
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            _ => String::new(),
        }
    }
    let contents = &result["contents"];
    let text = match contents {
        Value::Array(items) => items
            .iter()
            .map(one)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        other => one(other),
    };
    if text.trim().is_empty() {
        "Sem hover para esta posição.".into()
    } else {
        text
    }
}

/// Extrai a lista de `CompletionItem` de `result` (lista, `{"items": [...]}` ou `null`).
pub fn parse_completion_items(result: &Value) -> Vec<CompletionItem> {
    let arr = match result {
        Value::Array(a) => a,
        Value::Object(map) => match map.get("items").and_then(Value::as_array) {
            Some(a) => a,
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    arr.iter()
        .filter_map(|item| {
            let label = item.get("label").and_then(Value::as_str)?.to_string();
            let kind = item.get("kind").and_then(Value::as_u64);
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let documentation = match item.get("documentation") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Object(o)) => o.get("value").and_then(Value::as_str).map(String::from),
                _ => None,
            }
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
            Some(CompletionItem {
                label,
                kind,
                detail,
                documentation,
            })
        })
        .collect()
}

/// Hover do ZLS sobre `file_arg` na linha e coluna dadas (base 0, coluna
/// em unidades UTF-16, como no LSP). Devolve o texto do hover.
pub fn hover(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<String, LspError> {
    let file = std::fs::canonicalize(file_arg)
        .map_err(|_| LspError::Io(format!("Arquivo não encontrado: {file_arg}")))?;
    let text = std::fs::read_to_string(&file)
        .map_err(|e| LspError::Io(format!("Falha ao ler {}: {e}", file.display())))?;
    let uri = file_uri(&file);
    let root_uri = file_uri(file.parent().unwrap_or(Path::new("/")));

    let mut sess = LspSession::start(tc, &root_uri)?;
    sess.did_open(&uri, &text)?;
    let resp = sess.request(
        "textDocument/hover",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": column },
        }),
    )?;
    let text = hover_text(&resp["result"]);
    sess.close();
    Ok(text)
}

/// Divide um caminho de tipo nos pontos fora de parênteses (ex.:
/// `std.ArrayList(std.Io.Dir).Slice` → `["std", "ArrayList(std.Io.Dir)", "Slice"]`).
pub fn split_type_segments(expr: &str) -> Vec<&str> {
    let mut segs = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, c) in expr.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '.' if depth == 0 => {
                segs.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    segs.push(&expr[start..]);
    segs
}

/// Valida o argumento `<tipo>` de `members`/`zig_members`.
/// Exige começar com `std`, aceita argumentos de tipo (`std.ArrayList(u8)`)
/// e recusa quebra de linha e `;`.
pub fn validate_type(raw: &str) -> Result<&str, LspError> {
    if raw.contains('\n') || raw.contains('\r') {
        return Err(LspError::InvalidType(
            "Tipo inválido: não pode conter quebra de linha.".into(),
        ));
    }
    if raw.contains(';') {
        return Err(LspError::InvalidType(
            "Tipo inválido: não pode conter ';'.".into(),
        ));
    }
    let t = raw.trim();
    if t.is_empty() {
        return Err(LspError::InvalidType(
            "Tipo vazio. Escreva um caminho começando com 'std' (ex.: std.process.Init).".into(),
        ));
    }
    if t != "std" && !t.starts_with("std.") {
        let hint = if t.contains('.') {
            format!("escreva 'std.{t}' em vez de '{t}'")
        } else {
            format!("ex.: 'std.process.Init' ou 'std.{t}'")
        };
        return Err(LspError::InvalidType(format!(
            "O tipo deve começar com 'std' ({hint})."
        )));
    }
    let mut depth: i32 = 0;
    for c in t.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(LspError::InvalidType(format!(
                        "Tipo inválido: parênteses desbalanceados em '{t}'."
                    )));
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(LspError::InvalidType(format!(
            "Tipo inválido: parênteses desbalanceados em '{t}'."
        )));
    }
    if split_type_segments(t).iter().any(|s| s.is_empty()) {
        return Err(LspError::InvalidType(format!(
            "Tipo inválido: segmento vazio em '{t}'."
        )));
    }
    Ok(t)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Field,
    Function,
    TypeOrConst,
}

fn classify(item: &CompletionItem) -> Section {
    match item.kind {
        Some(KIND_FIELD) => Section::Field,
        Some(KIND_METHOD | KIND_FUNCTION | KIND_CONSTRUCTOR) => Section::Function,
        _ => {
            if item
                .detail
                .as_deref()
                .is_some_and(|d| d.starts_with("fn (") || d.starts_with("fn("))
            {
                Section::Function
            } else {
                Section::TypeOrConst
            }
        }
    }
}

pub(crate) fn is_fn_item(item: &CompletionItem) -> bool {
    classify(item) == Section::Function
}

/// Verdadeiro quando o item é uma função cuja assinatura devolve `type`.
pub(crate) fn is_type_fn_item(item: &CompletionItem) -> bool {
    is_fn_item(item) && fn_returns_type(item.detail.as_deref())
}

/// Remove operadores/snippets artificiais que o ZLS pode devolver depois do ponto
/// (como `.*`, `.?`, ou labels vazios).
pub(crate) fn is_member_item(item: &CompletionItem) -> bool {
    let mut chars = item.label.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => true,
        _ => false,
    }
}

/// Conta os parâmetros de uma assinatura `fn (...) ...`, respeitando
/// parênteses/colchetes/chaves aninhados. Devolve `None` se não for `fn(...)`.
fn fn_param_count(detail: &str) -> Option<usize> {
    let rest = detail.strip_prefix("fn ")?.trim_start().strip_prefix('(')
        .or_else(|| detail.strip_prefix("fn("))?;
    let mut depth = 0usize;
    let mut end = None;
    let mut commas = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                end = Some(i);
                break;
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    let inner = rest[..end?].trim();
    if inner.is_empty() {
        Some(0)
    } else {
        Some(commas + 1)
    }
}

/// Junta os itens de A (namespace/estáticos) e B (campos/métodos da instância).
/// A mesma função em A e B fica uma vez só, com a assinatura que tem o `self`
/// (preferindo quem tem mais parâmetros; no empate, B traz os tipos genéricos
/// já instanciados).
pub fn merge_completions(
    items_a: Vec<CompletionItem>,
    items_b: Vec<CompletionItem>,
) -> Vec<CompletionItem> {
    let mut out: Vec<CompletionItem> = Vec::new();
    for item in items_a.into_iter().filter(is_member_item) {
        if !out.iter().any(|e| e.label == item.label) {
            out.push(item);
        }
    }
    for item in items_b.into_iter().filter(is_member_item) {
        if let Some(existing) = out.iter_mut().find(|e| e.label == item.label) {
            let a_params = existing.detail.as_deref().and_then(fn_param_count);
            let b_params = item.detail.as_deref().and_then(fn_param_count);
            let prefer_b = match (a_params, b_params) {
                (Some(na), Some(nb)) => nb >= na,
                (None, Some(_)) => true,
                _ => existing.detail.is_none() && item.detail.is_some(),
            };
            if prefer_b {
                if item.detail.is_some() {
                    existing.detail = item.detail;
                }
                if item.kind.is_some() {
                    existing.kind = item.kind;
                }
            }
            if existing.documentation.is_none() {
                existing.documentation = item.documentation;
            }
        } else {
            out.push(item);
        }
    }
    out
}

/// Primeira frase da documentação, em uma linha, com teto de `max_chars`
/// caracteres (terminando em `...` quando cortada).
pub fn first_sentence(doc: &str, max_chars: usize) -> String {
    let mut para_lines: Vec<&str> = Vec::new();
    for line in doc.lines() {
        let t = line.trim();
        if t.is_empty() {
            if !para_lines.is_empty() {
                break;
            }
            continue;
        }
        para_lines.push(t);
    }
    let flat = para_lines.join(" ");
    if flat.is_empty() {
        return String::new();
    }

    // Procura o primeiro fim de frase (`.`, `!`, `?` seguido de espaço ou fim),
    // ignorando pontos dentro de crases `` `...` `` ou parênteses `(...)`.
    let bytes = flat.as_bytes();
    let mut in_tick = false;
    let mut paren_depth = 0usize;
    let mut end_idx = flat.len();
    for (i, c) in flat.char_indices() {
        match c {
            '`' => in_tick = !in_tick,
            '(' if !in_tick => paren_depth += 1,
            ')' if !in_tick => paren_depth = paren_depth.saturating_sub(1),
            '.' | '!' | '?' if !in_tick && paren_depth == 0 => {
                let next_i = i + c.len_utf8();
                let at_end = next_i >= bytes.len() || bytes[next_i].is_ascii_whitespace();
                if at_end {
                    end_idx = next_i;
                    break;
                }
            }
            _ => {}
        }
    }
    let sentence = flat[..end_idx].trim();
    if sentence.chars().count() <= max_chars {
        return sentence.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let cut = sentence
        .char_indices()
        .nth(keep)
        .map(|(i, _)| i)
        .unwrap_or(sentence.len());
    format!("{}...", sentence[..cut].trim_end())
}

/// Formata a assinatura de um membro (sem o comentário de documentação).
fn format_member_signature(item: &CompletionItem, section: Section) -> String {
    let detail = item.detail.as_deref().map(str::trim).unwrap_or("");
    match section {
        Section::Function => {
            if let Some(rest) = detail.strip_prefix("fn ") {
                format!("fn {}{}", item.label, rest)
            } else if let Some(rest) = detail.strip_prefix("fn(") {
                format!("fn {}({}", item.label, rest)
            } else if detail.is_empty() {
                format!("fn {}", item.label)
            } else {
                format!("{}: {}", item.label, detail)
            }
        }
        Section::Field | Section::TypeOrConst => {
            if detail.is_empty() {
                item.label.clone()
            } else if let Some(stripped) = detail.strip_prefix(&format!("{}:", item.label)) {
                format!("{}: {}", item.label, stripped.trim())
            } else {
                format!("{}: {}", item.label, detail)
            }
        }
    }
}

/// Monta o texto puro de `members`/`zig_members` a partir dos itens já
/// mesclados (função pura, testável sem ZLS).
pub fn format_members(type_name: &str, items: &[CompletionItem], filter: Option<&str>) -> String {
    let active_filter = filter.map(str::trim).filter(|s| !s.is_empty());
    let total = items.len();
    let matched: Vec<&CompletionItem> = match active_filter {
        Some(term) => {
            let needle = term.to_ascii_lowercase();
            items
                .iter()
                .filter(|i| i.label.to_ascii_lowercase().contains(&needle))
                .collect()
        }
        None => items.iter().collect(),
    };

    if let Some(term) = active_filter {
        if matched.is_empty() {
            let unidade = if total == 1 { "membro" } else { "membros" };
            return format!(
                "{type_name}\nNenhum membro encontrado com '{term}' ({total} {unidade} no total)."
            );
        }
    }

    let show_full_doc = active_filter.is_some() && matched.len() <= FULL_DOC_THRESHOLD;
    let mut fields = Vec::new();
    let mut funcs = Vec::new();
    let mut types = Vec::new();
    for item in matched {
        match classify(item) {
            Section::Field => fields.push(item),
            Section::Function => funcs.push(item),
            Section::TypeOrConst => types.push(item),
        }
    }

    let mut out = String::from(type_name);
    for (title, sec, list) in [
        ("campos:", Section::Field, fields),
        ("funções:", Section::Function, funcs),
        ("tipos e constantes:", Section::TypeOrConst, types),
    ] {
        if list.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(title);
        for item in list {
            let sig = format_member_signature(item, sec);
            out.push_str("\n  ");
            out.push_str(&sig);
            if let Some(doc) = &item.documentation {
                if show_full_doc {
                    for line in doc.lines() {
                        if line.trim().is_empty() {
                            out.push('\n');
                        } else {
                            out.push_str("\n    ");
                            out.push_str(line.strip_prefix(' ').unwrap_or(line).trim_end());
                        }
                    }
                } else {
                    let summary = first_sentence(doc, DOC_SUMMARY_MAX_CHARS);
                    if !summary.is_empty() {
                        out.push_str("  // ");
                        out.push_str(&summary);
                    }
                }
            }
        }
    }
    out
}

/// Remove `(...)` do fim de um segmento (ex.: `ArrayList(u8)` → `ArrayList`).
fn strip_type_args(seg: &str) -> &str {
    seg.split_once('(').map(|(name, _)| name).unwrap_or(seg)
}

/// Remove `(...)` de todos os segmentos para procurar fichas de migração.
pub(crate) fn strip_all_type_args(type_expr: &str) -> String {
    split_type_segments(type_expr)
        .into_iter()
        .map(strip_type_args)
        .collect::<Vec<_>>()
        .join(".")
}

/// Procura ficha de migração para o tipo pedido ou para o primeiro trecho
/// inexistente do caminho.
fn lookup_extinct_card(type_expr: &str, failing_path: &str) -> Option<&'static Card> {
    let stripped_full = strip_all_type_args(type_expr);
    let stripped_fail = strip_all_type_args(failing_path);
    search::extinct_card(type_expr)
        .or_else(|| search::extinct_card(&stripped_full))
        .or_else(|| search::extinct_card(failing_path))
        .or_else(|| search::extinct_card(&stripped_fail))
}

/// Verifica se uma assinatura `fn (...) <ret>` devolve exatamente `type`.
fn fn_returns_type(detail: Option<&str>) -> bool {
    let Some(detail) = detail else { return false };
    let rest = match detail
        .strip_prefix("fn ")
        .and_then(|s| s.trim_start().strip_prefix('('))
        .or_else(|| detail.strip_prefix("fn("))
    {
        Some(r) => r,
        None => return false,
    };
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => return rest[i + 1..].trim() == "type",
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Formata o erro de tipo inexistente com até 5 nomes parecidos e ficha de migração.
fn format_not_found(
    type_expr: &str,
    prefix: &str,
    missing: &str,
    prefix_items: &[CompletionItem],
) -> String {
    let missing_ident = strip_type_args(missing);
    let mut out = if let Some(found) = prefix_items.iter().find(|i| i.label == missing_ident) {
        let sig = format_member_signature(found, classify(found));
        if missing != missing_ident {
            format!(
                "Não foi possível resolver os membros de '{type_expr}' ('{prefix}.{missing_ident}' existe como `{sig}`; verifique os argumentos de tipo)."
            )
        } else if classify(found) == Section::Function {
            if fn_returns_type(found.detail.as_deref()) {
                format!(
                    "'{type_expr}' existe em '{prefix}' ({sig}), mas é uma função que devolve um tipo — passe os argumentos de tipo (ex.: {type_expr}(u8))."
                )
            } else {
                format!("'{type_expr}' é uma função em '{prefix}' ({sig}), não um tipo.")
            }
        } else {
            format!("'{type_expr}' existe em '{prefix}' ({sig}), mas não tem membros.")
        }
    } else {
        let mut msg = format!("{prefix} existe, mas não tem '{missing_ident}'.");
        let names: Vec<String> = prefix_items.iter().map(|i| i.label.clone()).collect();
        let mut suggestions = search::suggest_names(&names, missing_ident);
        suggestions.truncate(MAX_MEMBER_SUGGESTIONS);
        if !suggestions.is_empty() {
            msg.push_str(&format!("\nParecidos em {prefix}: {}", suggestions.join(", ")));
        }
        msg
    };

    let failing_path = format!("{prefix}.{missing}");
    if let Some(card) = lookup_extinct_card(type_expr, &failing_path) {
        out.push_str(&format!(
            "\n\nFicha de migração ({}): {}\nAntes:\n{}\nAgora:\n{}",
            card.id,
            card.explanation,
            card.before.trim_end(),
            card.after.trim_end(),
        ));
    }
    out
}

/// Consulta os membros de `type_arg` na biblioteca padrão via ZLS (uma única
/// sessão LSP para A, B e eventual diagnóstico do trecho que existe).
pub fn members(tc: &Toolchain, type_arg: &str, filter: Option<&str>) -> Result<String, LspError> {
    let type_expr = validate_type(type_arg)?;
    let root_uri = file_uri(&tc.root);
    let mut sess = LspSession::start(tc, &root_uri)?;

    let (items_a, items_b) = sess.complete_type(type_expr)?;
    let merged = merge_completions(items_a, items_b);
    if !merged.is_empty() {
        sess.close();
        return Ok(format_members(type_expr, &merged, filter));
    }

    // Não achou membros: caminha para trás pelos prefixos na mesma sessão
    // para descobrir até onde o caminho existe.
    let segs = split_type_segments(type_expr);
    let mut err_msg = format!("Tipo não encontrado: '{type_expr}'.");
    for i in (1..segs.len()).rev() {
        let prefix = segs[..i].join(".");
        let missing = segs[i];
        let (pa, pb) = sess.complete_type(&prefix)?;
        let prefix_items = merge_completions(pa, pb);
        if !prefix_items.is_empty() {
            err_msg = format_not_found(type_expr, &prefix, missing, &prefix_items);
            break;
        }
    }
    sess.close();
    Err(LspError::NotFound(err_msg))
}

/// Ponto de entrada do comando `members` no CLI.
pub fn run_members(type_arg: &str, filter: Option<&str>) -> ExitCode {
    if let Err(e) = validate_type(type_arg) {
        eprintln!("{e}");
        return ExitCode::from(2);
    }
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    match members(&tc, type_arg, filter) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(LspError::InvalidType(msg)) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_preserva_caminho_simples() {
        assert_eq!(
            file_uri(Path::new("/tmp/projeto/main.zig")),
            "file:///tmp/projeto/main.zig"
        );
    }

    #[test]
    fn file_uri_codifica_espacos_e_acentos() {
        let uri = file_uri(Path::new("/tmp/meu projeto/ação.zig"));
        assert!(uri.starts_with("file:///tmp/meu%20projeto/"));
        assert!(!uri.contains(' '));
        assert!(uri.contains("%C3%A7")); // ç em UTF-8
    }

    #[test]
    fn hover_text_extrai_markupcontent_string_e_lista() {
        let markup = json!({"contents": {"kind": "plaintext", "value": "fn soma() u32"}});
        assert_eq!(hover_text(&markup), "fn soma() u32");
        let string = json!({"contents": "const x: u32"});
        assert_eq!(hover_text(&string), "const x: u32");
        let lista = json!({"contents": ["fn f()", {"kind": "markdown", "value": "doc"}]});
        assert_eq!(hover_text(&lista), "fn f()\n\ndoc");
    }

    #[test]
    fn hover_vazio_vira_mensagem_amigavel() {
        assert_eq!(hover_text(&json!({"contents": null})), "Sem hover para esta posição.");
        assert_eq!(hover_text(&json!({})), "Sem hover para esta posição.");
        assert_eq!(
            hover_text(&json!({"contents": {"kind": "plaintext", "value": "  "}})),
            "Sem hover para esta posição."
        );
    }

    #[test]
    fn parse_completion_aceita_lista_objeto_e_null() {
        let lista = json!([
            {"label": "minimal", "kind": 5, "detail": "Minimal", "documentation": {"kind": "plaintext", "value": "Doc."}},
            {"label": "Minimal", "kind": 22, "detail": "type", "documentation": "Texto puro."}
        ]);
        let items = parse_completion_items(&lista);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "minimal");
        assert_eq!(items[0].kind, Some(5));
        assert_eq!(items[0].detail.as_deref(), Some("Minimal"));
        assert_eq!(items[0].documentation.as_deref(), Some("Doc."));
        assert_eq!(items[1].documentation.as_deref(), Some("Texto puro."));

        let obj = json!({"isIncomplete": false, "items": [{"label": "cwd", "kind": 3, "detail": "fn () Dir"}]});
        let items = parse_completion_items(&obj);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "cwd");

        assert!(parse_completion_items(&Value::Null).is_empty());
        assert!(parse_completion_items(&json!({})).is_empty());
    }

    #[test]
    fn validate_type_exige_std_e_recusa_quebra_e_ponto_e_virgula() {
        assert_eq!(validate_type("std").unwrap(), "std");
        assert_eq!(validate_type("std.process.Init").unwrap(), "std.process.Init");
        assert_eq!(validate_type("std.ArrayList(u8)").unwrap(), "std.ArrayList(u8)");
        assert_eq!(validate_type("std.StringHashMap(usize)").unwrap(), "std.StringHashMap(usize)");
        assert_eq!(
            validate_type("std.heap.DebugAllocator(.{})").unwrap(),
            "std.heap.DebugAllocator(.{})"
        );

        let err_sem_std = validate_type("process.Init").unwrap_err().to_string();
        assert!(err_sem_std.contains("std.process.Init"), "{err_sem_std}");
        let err_init = validate_type("Init").unwrap_err().to_string();
        assert!(err_init.contains("std"), "{err_init}");
        assert!(validate_type("stdx").is_err());
        assert!(validate_type("").is_err());
        assert!(validate_type("std.process.Init\nconst y = 1").is_err());
        assert!(validate_type("std.process.Init\r").is_err());
        assert!(validate_type("std.process.Init;").is_err());
        assert!(validate_type("std.").is_err());
        assert!(validate_type("std..Io").is_err());
        assert!(validate_type("std.ArrayList(u8").is_err());
    }

    #[test]
    fn split_type_segments_preserva_pontos_dentro_de_parenteses() {
        assert_eq!(
            split_type_segments("std.ArrayList(std.Io.Dir).Slice"),
            vec!["std", "ArrayList(std.Io.Dir)", "Slice"]
        );
    }

    #[test]
    fn first_sentence_corta_na_primeira_frase_e_em_120_caracteres() {
        let doc = "Permanent storage for the entire process, cleaned automatically on\nexit. Threadsafe.\n\nSecond paragraph.";
        assert_eq!(
            first_sentence(doc, 120),
            "Permanent storage for the entire process, cleaned automatically on exit."
        );
        let com_crase = "Use `std.Io.Dir.cwd()` instead. More details.";
        assert_eq!(first_sentence(com_crase, 120), "Use `std.Io.Dir.cwd()` instead.");

        let longa = "é".repeat(150);
        let cortada = first_sentence(&longa, 120);
        assert!(cortada.chars().count() <= 120);
        assert!(cortada.ends_with("..."));
    }

    #[test]
    fn merge_completions_deduplica_mantendo_assinatura_com_self() {
        // Caso 1: A traz assinatura com self (2 params), B sem self (1 param) -> fica A.
        let a = vec![
            CompletionItem {
                label: "openFile".into(),
                kind: Some(KIND_FUNCTION),
                detail: Some("fn (dir: Dir, sub_path: []const u8) !File".into()),
                documentation: Some("Opens a file.".into()),
            },
            CompletionItem {
                label: "Minimal".into(),
                kind: Some(22),
                detail: Some("type".into()),
                documentation: None,
            },
        ];
        let b = vec![
            CompletionItem {
                label: "handle".into(),
                kind: Some(KIND_FIELD),
                detail: Some("Handle".into()),
                documentation: None,
            },
            CompletionItem {
                label: "openFile".into(),
                kind: Some(KIND_METHOD),
                detail: Some("fn (sub_path: []const u8) !File".into()),
                documentation: None,
            },
        ];
        let merged = merge_completions(a, b);
        assert_eq!(merged.len(), 3);
        let open = merged.iter().find(|i| i.label == "openFile").unwrap();
        assert_eq!(
            open.detail.as_deref(),
            Some("fn (dir: Dir, sub_path: []const u8) !File")
        );

        // Caso 2: A e B trazem self (mesmo nº de params), mas B tem o tipo genérico instanciado.
        let ga = vec![CompletionItem {
            label: "append".into(),
            kind: Some(KIND_FUNCTION),
            detail: Some("fn (self: *Aligned(T), gpa: Allocator, item: T) !void".into()),
            documentation: Some("Extend the list.".into()),
        }];
        let gb = vec![CompletionItem {
            label: "append".into(),
            kind: Some(KIND_METHOD),
            detail: Some("fn (self: *Aligned(u8), gpa: Allocator, item: u8) !void".into()),
            documentation: None,
        }];
        let merged = merge_completions(ga, gb);
        assert_eq!(merged.len(), 1);
        assert_eq!(
            merged[0].detail.as_deref(),
            Some("fn (self: *Aligned(u8), gpa: Allocator, item: u8) !void")
        );
        assert_eq!(merged[0].documentation.as_deref(), Some("Extend the list."));
    }

    #[test]
    fn format_members_monta_secoes_omite_vazias_e_filtra() {
        let items = vec![
            CompletionItem {
                label: "minimal".into(),
                kind: Some(KIND_FIELD),
                detail: Some("Minimal".into()),
                documentation: Some("`Init` is a superset of `Minimal`; the latter is included here.\nMore info.".into()),
            },
            CompletionItem {
                label: "openFile".into(),
                kind: Some(KIND_METHOD),
                detail: Some("fn (dir: Dir, io: Io) !File".into()),
                documentation: Some("Opens a file.\n\n Second paragraph with details.".into()),
            },
            CompletionItem {
                label: "Minimal".into(),
                kind: Some(22),
                detail: Some("type".into()),
                documentation: None,
            },
        ];

        // Sem filtro: 1 linha por membro, comentário = primeira frase.
        let full = format_members("std.process.Init", &items, None);
        assert_eq!(
            full,
            concat!(
                "std.process.Init\n",
                "campos:\n",
                "  minimal: Minimal  // `Init` is a superset of `Minimal`; the latter is included here.\n",
                "funções:\n",
                "  fn openFile(dir: Dir, io: Io) !File  // Opens a file.\n",
                "tipos e constantes:\n",
                "  Minimal: type",
            )
        );

        // Filtro sem diferenciar maiúsculas e <= 5 membros: doc inteira indentada embaixo, seções vazias omitidas.
        let filtered = format_members("std.process.Init", &items, Some("OPENFILE"));
        assert_eq!(
            filtered,
            concat!(
                "std.process.Init\n",
                "funções:\n",
                "  fn openFile(dir: Dir, io: Io) !File\n",
                "    Opens a file.\n",
                "\n",
                "    Second paragraph with details.",
            )
        );

        // Filtro sem casamento: avisa e diz quantos membros o tipo tem.
        let empty = format_members("std.process.Init", &items, Some("naoExiste"));
        assert!(empty.contains("Nenhum membro encontrado com 'naoExiste'"), "{empty}");
        assert!(empty.contains("3 membros"), "{empty}");
    }

    #[test]
    fn format_members_com_mais_de_5_filtrados_mantem_uma_linha() {
        let items: Vec<CompletionItem> = (0..7)
            .map(|i| CompletionItem {
                label: format!("getItem{i}"),
                kind: Some(KIND_FUNCTION),
                detail: Some("fn () void".into()),
                documentation: Some("First sentence.\n\nSecond paragraph.".into()),
            })
            .collect();
        let text = format_members("std.Demo", &items, Some("get"));
        assert!(text.contains("  // First sentence."), "{text}");
        assert!(!text.contains("Second paragraph."), "{text}");
    }

    #[test]
    fn format_not_found_traz_prefixo_ate_5_sugestoes_e_ficha() {
        let prefix_items: Vec<CompletionItem> = ["Init", "InitA", "InitB", "InitC", "InitD", "InitE", "Child"]
            .iter()
            .map(|n| CompletionItem {
                label: (*n).into(),
                kind: Some(22),
                detail: Some("type".into()),
                documentation: None,
            })
            .collect();
        let msg = format_not_found("std.process.Initt", "std.process", "Initt", &prefix_items);
        assert!(msg.starts_with("std.process existe, mas não tem 'Initt'."), "{msg}");
        assert!(msg.contains("Parecidos em std.process:"), "{msg}");
        let parecidos_line = msg.lines().find(|l| l.starts_with("Parecidos")).unwrap();
        let count = parecidos_line.split(':').nth(1).unwrap().split(',').count();
        assert!(count <= 5, "mais de 5 sugestões: {parecidos_line}");
        assert!(parecidos_line.contains("Init"), "{parecidos_line}");

        let msg_extinct = format_not_found("std.Thread.Mutex", "std.Thread", "Mutex", &[]);
        assert!(msg_extinct.contains("std.Thread existe, mas não tem 'Mutex'."), "{msg_extinct}");
        assert!(msg_extinct.contains("Ficha de migração (thread-mutex)"), "{msg_extinct}");
        assert!(msg_extinct.contains("std.Io.Mutex"), "{msg_extinct}");
    }

    #[test]
    fn format_not_found_dica_de_tipo_so_para_funcao_que_devolve_type() {
        let items = vec![
            CompletionItem {
                label: "openFile".into(),
                kind: Some(KIND_FUNCTION),
                detail: Some("fn (dir: Dir, io: Io, sub_path: []const u8) !File".into()),
                documentation: None,
            },
            CompletionItem {
                label: "ArrayList".into(),
                kind: Some(KIND_FUNCTION),
                detail: Some("fn (comptime T: type) type".into()),
                documentation: None,
            },
        ];
        let fn_msg = format_not_found("std.Io.Dir.openFile", "std.Io.Dir", "openFile", &items);
        assert!(fn_msg.contains("é uma função"), "{fn_msg}");
        assert!(fn_msg.contains("fn openFile(dir: Dir, io: Io, sub_path: []const u8) !File"), "{fn_msg}");
        assert!(!fn_msg.contains("(u8)"), "não deve sugerir (u8) para função comum: {fn_msg}");

        let gen_msg = format_not_found("std.ArrayList", "std", "ArrayList", &items);
        assert!(gen_msg.contains("devolve um tipo"), "{gen_msg}");
        assert!(gen_msg.contains("std.ArrayList(u8)"), "{gen_msg}");
    }
}

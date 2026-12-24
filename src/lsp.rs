// anvil-zig: modulo-verificado
//! Cliente LSP mínimo sobre stdio para o ZLS instalado.
//!
//! Suporta `hover` (sobre um arquivo no disco) e `members` (sobre documentos
//! em memória via `didOpen`, sem gravar nada no disco), dividindo a mesma
//! sessão LSP (`LspSession`: initialize → initialized → pedidos → shutdown →
//! exit). `hover` recebe linha e coluna base 1 (coluna em bytes, como nos
//! diagnósticos do Zig) e converte para base 0 / UTF-16 ao falar com o ZLS.

use std::io::{BufRead, BufReader, Read, Write};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use crate::cards::Card;
use crate::project;
use crate::scan;
use crate::search;
use crate::toolchain::Toolchain;

/// Orçamento total de uma sessão LSP (partida do ZLS + análise).
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// Teto de caracteres para o resumo de documentação (primeira frase).
const DOC_SUMMARY_MAX_CHARS: usize = 120;
/// Quantidade máxima de membros filtrados para mostrar assinatura e doc completas.
const FULL_DOC_THRESHOLD: usize = 5;
/// Teto de caracteres por linha na listagem de membros (sem filtro <= 5).
pub const MAX_MEMBER_LINE_CHARS: usize = 200;
/// Teto total de caracteres na listagem de membros antes de reduzir o detalhe.
pub const MAX_MEMBERS_TOTAL_CHARS: usize = 12_000;
/// Espaço mínimo restante na linha para incluir comentário `// ...`.
const MIN_COMMENT_CHARS: usize = 15;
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

/// Próxima mensagem do ZLS, respeitando o prazo.
fn recv_message(rx: &mpsc::Receiver<Value>, deadline: Instant) -> Result<Value, LspError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(LspError::Timeout);
    }
    rx.recv_timeout(remaining).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => LspError::Timeout,
        mpsc::RecvTimeoutError::Disconnected => {
            LspError::Protocol("ZLS fechou a saída antes de responder.".into())
        }
    })
}

/// `None` se a mensagem não é a resposta do pedido `id`; senão, se deu certo.
fn response_for(msg: &Value, id: u64) -> Option<Result<(), LspError>> {
    if msg.get("method").is_some() || msg.get("id").and_then(Value::as_u64) != Some(id) {
        return None;
    }
    Some(match msg.get("error") {
        Some(err) => {
            let message = err.get("message").and_then(Value::as_str).unwrap_or("erro desconhecido");
            Err(LspError::Protocol(format!("ZLS respondeu com erro: {message}")))
        }
        None => Ok(()),
    })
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
    build: BuildLoad,
}

/// Carga do `build.zig` pelo ZLS: até acabar, `@import("modulo")` não resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuildLoad {
    NotStarted,
    Running,
    Done,
    Failed,
}

/// Quanto esperar o ZLS começar a carregar o `build.zig`.
const BUILD_START_TIMEOUT: Duration = Duration::from_secs(3);

impl Drop for LspSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LspSession {
    /// Inicia o ZLS e executa o handshake LSP (`initialize` → `initialized`).
    pub(crate) fn start(tc: &Toolchain, root_uri: &str) -> Result<Self, LspError> {
        let mut cmd = Command::new(&tc.zls);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        // Perto de um build.zig o ZLS roda `zig build` por conta própria; sem
        // isto ele criaria `.zig-cache` na pasta do projeto.
        if let Ok((local, global)) = crate::cache::ensure() {
            cmd.env("ZIG_LOCAL_CACHE_DIR", local).env("ZIG_GLOBAL_CACHE_DIR", global);
        }
        let mut child = cmd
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
            build: BuildLoad::NotStarted,
        };

        let zig_exe = tc.zig.display().to_string();
        sess.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {
                    // Faz o ZLS avisar quando termina de carregar o build.zig.
                    "window": { "workDoneProgress": true },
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
        loop {
            let msg = self.recv(self.deadline)?;
            if let Some(result) = response_for(&msg, id) {
                return result.map(|()| msg);
            }
        }
    }

    /// Próxima mensagem do ZLS, já anotando o andamento da carga do `build.zig`
    /// e respondendo aos pedidos que ele faz ao cliente.
    fn recv(&mut self, deadline: Instant) -> Result<Value, LspError> {
        let msg = recv_message(&self.rx, deadline)?;
        if msg.get("method").is_some() {
            if let Some(id) = msg.get("id") {
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": null});
                write_message(&mut self.stdin, &reply)
                    .map_err(|e| LspError::Io(format!("Falha ao falar com o ZLS: {e}")))?;
            }
        }
        if msg["method"] == "$/progress" {
            let value = &msg["params"]["value"];
            match value["kind"].as_str() {
                Some("begin") => self.build = BuildLoad::Running,
                Some("end") if value["message"] == "Success" => self.build = BuildLoad::Done,
                Some("end") => self.build = BuildLoad::Failed,
                _ => {}
            }
        }
        Ok(msg)
    }

    /// Garante que os módulos importados por nome em um arquivo aberto resolvam.
    /// O ZLS só carrega o `build.zig` ao analisar um desses imports; o pedido de
    /// tokens semânticos o faz analisar o arquivo todo.
    fn load_modules(&mut self, uri: &str, source: &str) -> Result<(), LspError> {
        if self.build != BuildLoad::NotStarted || !scan::imports_module(source) {
            return Ok(());
        }
        self.request("textDocument/semanticTokens/full", json!({"textDocument": {"uri": uri}}))?;
        self.wait_build()
    }

    /// Espera o ZLS terminar de carregar o `build.zig`. Sem ele começar em
    /// [`BUILD_START_TIMEOUT`], segue sem esperar.
    fn wait_build(&mut self) -> Result<(), LspError> {
        let start = Instant::now() + BUILD_START_TIMEOUT;
        while matches!(self.build, BuildLoad::NotStarted | BuildLoad::Running) {
            let limit = if self.build == BuildLoad::NotStarted { start } else { self.deadline };
            match self.recv(limit) {
                Ok(_) => {}
                Err(LspError::Timeout) if self.build == BuildLoad::NotStarted => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Aviso para quem pediu algo que depende de um `build.zig` que falhou.
    fn build_note(&self) -> &'static str {
        if self.build == BuildLoad::Failed {
            "\nO ZLS não conseguiu carregar o build.zig: módulos importados por nome não resolvem. Confira com zig_build."
        } else {
            ""
        }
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

    pub(crate) fn did_close(&mut self, uri: &str) -> Result<(), LspError> {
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
        let uri = self.open_memory(text)?;
        let items = self.complete_at(&uri, line, character)?;
        let _ = self.did_close(&uri);
        Ok(items)
    }

    /// Abre `text` como documento só em memória, na raiz da sessão, e devolve
    /// o URI dele.
    pub(crate) fn open_memory(&mut self, text: &str) -> Result<String, LspError> {
        self.doc_seq += 1;
        let uri = format!("{}/anvil-zig-mem-{}.zig", self.root_uri.trim_end_matches('/'), self.doc_seq);
        self.did_open(&uri, text)?;
        Ok(uri)
    }

    /// Completions na posição LSP (base 0, UTF-16) de um documento aberto.
    pub(crate) fn complete_at(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
    ) -> Result<Vec<CompletionItem>, LspError> {
        let resp = self.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
            }),
        )?;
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
        let limit = Instant::now() + Duration::from_secs(5);
        while recv_message(&self.rx, limit).is_ok_and(|msg| response_for(&msg, id).is_none()) {}
        let _ = write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
        );
    }
}

/// Extrai o texto de `result.contents` (string, MarkupContent ou lista).
/// Devolve `None` quando o ZLS não encontrou símbolo na posição.
fn hover_text(result: &Value) -> Option<String> {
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
        None
    } else {
        Some(text)
    }
}

/// Converte posição base 1 (coluna em bytes, como nos diagnósticos do Zig)
/// para posição LSP base 0 com coluna em unidades UTF-16. Se o deslocamento
/// cair no meio de um caractere UTF-8, recua para o início desse caractere.
pub fn byte_pos_to_utf16(text: &str, line: u32, column: u32) -> (u32, u32) {
    let lsp_line = line.saturating_sub(1);
    let byte_col = column.saturating_sub(1) as usize;
    let utf16_col: usize = match text.lines().nth(lsp_line as usize) {
        Some(src_line) => {
            let mut idx = byte_col.min(src_line.len());
            while idx > 0 && !src_line.is_char_boundary(idx) {
                idx -= 1;
            }
            src_line[..idx].encode_utf16().count()
        }
        None => byte_col,
    };
    (lsp_line, utf16_col as u32)
}

/// Mensagem amigável quando não há símbolo no hover, mostrando a linha de
/// código que está naquela posição para ajudar a ajustar a coluna.
fn format_no_hover(source: &str, line: u32, column: u32) -> String {
    let idx = line.saturating_sub(1) as usize;
    match source.lines().nth(idx) {
        Some(src_line) => {
            format!("Sem símbolo na linha {line}, coluna {column}:\n{line}: {src_line}")
        }
        None => {
            let total = source.lines().count();
            let unidade = if total == 1 { "linha" } else { "linhas" };
            format!(
                "Sem símbolo na linha {line}, coluna {column} (o arquivo tem {total} {unidade})."
            )
        }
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

/// Hover do ZLS sobre `file_arg` na linha e coluna dadas (base 1, coluna
/// em bytes, como nos diagnósticos do Zig — convertida para UTF-16 ao chamar
/// o ZLS). Sem símbolo na posição, devolve a linha de código correspondente.
pub fn hover(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<String, LspError> {
    let file = std::fs::canonicalize(file_arg)
        .map_err(|_| LspError::Io(format!("Arquivo não encontrado: {file_arg}")))?;
    let source = std::fs::read_to_string(&file)
        .map_err(|e| LspError::Io(format!("Falha ao ler {}: {e}", file.display())))?;
    let (lsp_line, lsp_col) = byte_pos_to_utf16(&source, line, column);
    let uri = file_uri(&file);
    let root_uri = file_uri(file.parent().unwrap_or(Path::new("/")));

    let mut sess = LspSession::start(tc, &root_uri)?;
    sess.did_open(&uri, &source)?;
    let params = json!({
        "textDocument": { "uri": uri },
        "position": { "line": lsp_line, "character": lsp_col },
    });
    let mut text = hover_text(&sess.request("textDocument/hover", params.clone())?["result"]);
    // Sem resposta completa em um projeto: falta o ZLS carregar os módulos.
    let partial = text.as_ref().is_none_or(|t| t.contains("(unknown)"));
    if partial && project::find_project(&file).is_some() {
        sess = open_file(tc, file_arg)?.0;
        text = hover_text(&sess.request("textDocument/hover", params)?["result"]);
    }
    let out = text.unwrap_or_else(|| {
        format!("{}{}", format_no_hover(&source, line, column), sess.build_note())
    });
    sess.close();
    Ok(out)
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
    let t = validate_expr(raw)?;
    if t != "std" && !t.starts_with("std.") {
        let hint = if t.contains('.') {
            format!("escreva 'std.{t}' em vez de '{t}'")
        } else {
            format!("ex.: 'std.process.Init' ou 'std.{t}'")
        };
        return Err(LspError::InvalidType(format!(
            "O tipo deve começar com 'std' ({hint}). Para um tipo do seu código, informe também o arquivo ('file')."
        )));
    }
    Ok(t)
}

/// Confere a forma de uma expressão de tipo, sem exigir que seja da `std`.
pub fn validate_expr(raw: &str) -> Result<&str, LspError> {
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
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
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

/// Verdadeiro quando a documentação começa com "Deprecated" (sem diferenciar caixa).
pub(crate) fn is_deprecated_doc(doc: &str) -> bool {
    let trimmed = doc.trim_start();
    trimmed
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("deprecated"))
}

/// Corta `s` em no máximo `max_chars` caracteres, terminando em `...`.
fn truncate_with_ellipsis(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let cut = s
        .char_indices()
        .nth(keep)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    format!("{}...", s[..cut].trim_end())
}

/// Quanto de cada membro entra na listagem, do mais completo ao mais curto.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    /// Assinatura e documentação inteiras (filtro com poucos membros).
    Full,
    /// Assinatura e a primeira frase da documentação.
    Summary,
    /// Só a assinatura; descontinuados levam o aviso e a frase original.
    DeprecatedNote,
    /// Só a assinatura; descontinuados levam o aviso curto.
    DeprecatedTag,
    /// Assinatura só em campos e nas funções de uso comum: tipos, constantes,
    /// funções descontinuadas e implementações de vtable ficam com os nomes.
    MainSignatures,
    /// Só os nomes em todas as seções.
    NamesOnly,
}

/// Aviso nos membros cuja documentação começa com "Deprecated".
const DEPRECATED_TAG: &str = "  // descontinuado";

/// Implementação interna de vtable (ex.: `failingDirStat` em `std.Io`): recebe
/// o ponteiro opaco no primeiro parâmetro e não é chamada diretamente.
fn is_vtable_impl(item: &CompletionItem) -> bool {
    item.detail.as_deref().is_some_and(|d| d.contains("(userdata: ?*anyopaque"))
}

/// Monta a listagem por seção. Fora de `Detail::Full`, nenhuma linha passa de
/// `MAX_MEMBER_LINE_CHARS`.
fn render_member_sections(
    type_name: &str,
    groups: &[(&str, Section, &[&CompletionItem])],
    detail: Detail,
) -> String {
    let mut out = String::from(type_name);
    for &(title, sec, list) in groups {
        if list.is_empty() {
            continue;
        }
        let mut shown = list.to_vec();
        let mut names: Vec<(&str, Vec<&CompletionItem>)> = Vec::new();
        if detail == Detail::NamesOnly || (detail == Detail::MainSignatures && sec == Section::TypeOrConst) {
            names.push((title, std::mem::take(&mut shown)));
        } else if detail == Detail::MainSignatures && sec == Section::Function {
            let (vtable, rest): (Vec<_>, Vec<_>) = shown.into_iter().partition(|i| is_vtable_impl(i));
            let (old, main): (Vec<_>, Vec<_>) = rest
                .into_iter()
                .partition(|i| i.documentation.as_deref().is_some_and(is_deprecated_doc));
            shown = main;
            names.push(("funções descontinuadas:", old));
            names.push(("implementações internas de vtable:", vtable));
        }
        if !shown.is_empty() {
            out.push('\n');
            out.push_str(title);
        }
        for item in shown {
            let raw_sig = format_member_signature(item, sec);
            out.push_str("\n  ");
            if detail == Detail::Full {
                out.push_str(&raw_sig);
                push_full_doc(&mut out, item);
            } else {
                push_member_line(&mut out, item, &raw_sig, detail);
            }
        }
        for (title, list) in names.iter().filter(|(_, list)| !list.is_empty()) {
            out.push('\n');
            out.push_str(title);
            push_names(&mut out, list);
        }
    }
    let total: usize = groups.iter().map(|(_, _, list)| list.len()).sum();
    let shown = match detail {
        Detail::MainSignatures => "assinatura só nos campos e nas funções de uso comum",
        Detail::NamesOnly => "mostrando só os nomes",
        _ => return out,
    };
    out.push_str(&format!(
        "\n\nMuitos membros ({total} no total): {shown}. Use filter (ou --grep) para ver assinaturas e documentação."
    ));
    out
}

/// Documentação inteira, indentada embaixo da assinatura.
fn push_full_doc(out: &mut String, item: &CompletionItem) {
    for line in item.documentation.iter().flat_map(|doc| doc.lines()) {
        if line.trim().is_empty() {
            out.push('\n');
        } else {
            out.push_str("\n    ");
            out.push_str(line.strip_prefix(' ').unwrap_or(line).trim_end());
        }
    }
}

/// Uma linha por membro: assinatura (cortada se preciso) e o comentário que
/// `detail` permitir e couber.
fn push_member_line(out: &mut String, item: &CompletionItem, raw_sig: &str, detail: Detail) {
    let flat_sig = raw_sig.split_whitespace().collect::<Vec<_>>().join(" ");
    let max_sig = MAX_MEMBER_LINE_CHARS.saturating_sub(2);
    let doc = item.documentation.as_deref();
    if detail == Detail::Summary {
        let sig = truncate_with_ellipsis(&flat_sig, max_sig);
        out.push_str(&sig);
        let rem = max_sig.saturating_sub(sig.chars().count() + 5);
        if let Some(doc) = doc.filter(|_| rem >= MIN_COMMENT_CHARS) {
            let summary = first_sentence(doc, DOC_SUMMARY_MAX_CHARS.min(rem));
            if !summary.is_empty() {
                out.push_str("  // ");
                out.push_str(&summary);
            }
        }
        return;
    }
    let Some(doc) = doc.filter(|d| is_deprecated_doc(d)) else {
        out.push_str(&truncate_with_ellipsis(&flat_sig, max_sig));
        return;
    };
    let sig = truncate_with_ellipsis(&flat_sig, max_sig - DEPRECATED_TAG.chars().count());
    out.push_str(&sig);
    out.push_str(DEPRECATED_TAG);
    if detail == Detail::DeprecatedNote {
        let note = format!(": {}", first_sentence(doc, DOC_SUMMARY_MAX_CHARS));
        let used = sig.chars().count() + DEPRECATED_TAG.chars().count();
        if used + note.chars().count() <= max_sig {
            out.push_str(&note);
        }
    }
}

/// Nomes separados por vírgula, em linhas de até `MAX_MEMBER_LINE_CHARS`.
fn push_names(out: &mut String, list: &[&CompletionItem]) {
    let mut line = String::from(" ");
    for (idx, item) in list.iter().enumerate() {
        let comma = if idx + 1 == list.len() { "" } else { "," };
        let piece = format!(" {}{comma}", item.label);
        if line.len() > 1 && line.chars().count() + piece.chars().count() > MAX_MEMBER_LINE_CHARS {
            out.push('\n');
            out.push_str(&line);
            line = String::from(" ");
        }
        line.push_str(&piece);
    }
    out.push('\n');
    out.push_str(&line);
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

    let show_full = active_filter.is_some() && matched.len() <= FULL_DOC_THRESHOLD;
    let mut fields = Vec::new();
    let mut funcs = Vec::new();
    let mut types = Vec::new();
    for item in &matched {
        match classify(item) {
            Section::Field => fields.push(*item),
            Section::Function => funcs.push(*item),
            Section::TypeOrConst => types.push(*item),
        }
    }
    let groups: [(&str, Section, &[&CompletionItem]); 3] = [
        ("campos:", Section::Field, &fields),
        ("funções:", Section::Function, &funcs),
        ("tipos e constantes:", Section::TypeOrConst, &types),
    ];

    if show_full {
        return render_member_sections(type_name, &groups, Detail::Full);
    }
    // Do mais completo ao mais curto, para no primeiro que couber no teto.
    for detail in [Detail::Summary, Detail::DeprecatedNote, Detail::DeprecatedTag, Detail::MainSignatures] {
        let text = render_member_sections(type_name, &groups, detail);
        if text.chars().count() <= MAX_MEMBERS_TOTAL_CHARS {
            return text;
        }
    }
    render_member_sections(type_name, &groups, Detail::NamesOnly)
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

/// Membros de um tipo escrito como no arquivo dado (`Ponto`, `util.Ponto`,
/// `std.ArrayList(Ponto)`). O texto extra existe só na memória do ZLS.
pub fn members_in_file(
    tc: &Toolchain, file_arg: &str, type_arg: &str, filter: Option<&str>,
) -> Result<String, LspError> {
    let expr = validate_expr(type_arg)?;
    let (mut sess, open) = open_file(tc, file_arg)?;
    let base = open.source.trim_end();
    let line = base.lines().count() as u32;
    let mut found = Vec::new();
    for (head, tail) in [
        (format!("const anvil_zig_x = {expr}"), ".;\n".to_string()),
        (format!("fn anvil_zig_f(x: {expr}) void {{ x"), ".; }\n".to_string()),
    ] {
        sess.did_close(&open.uri)?;
        sess.did_open(&open.uri, &format!("{base}\n{head}{tail}"))?;
        found.push(sess.complete_at(&open.uri, line, head.encode_utf16().count() as u32 + 1)?);
    }
    let instance = found.pop().unwrap_or_default();
    let merged = merge_completions(found.pop().unwrap_or_default(), instance);
    let note = sess.build_note();
    sess.close();
    if merged.is_empty() {
        return Err(LspError::NotFound(format!(
            "Tipo não encontrado em {}: '{expr}'. Escreva-o como no próprio arquivo.{note}",
            open.path.display()
        )));
    }
    Ok(format_members(expr, &merged, filter))
}

/// Arquivo do usuário aberto em uma sessão do ZLS.
struct OpenFile {
    path: PathBuf,
    uri: String,
    source: String,
    project: Option<PathBuf>,
}

/// Abre o arquivo no ZLS e, em projeto, espera o `build.zig` ser carregado.
fn open_file(tc: &Toolchain, file_arg: &str) -> Result<(LspSession, OpenFile), LspError> {
    let path = std::fs::canonicalize(file_arg)
        .map_err(|_| LspError::Io(format!("Arquivo não encontrado: {file_arg}")))?;
    let source = std::fs::read_to_string(&path)
        .map_err(|e| LspError::Io(format!("Falha ao ler {}: {e}", path.display())))?;
    let project = project::find_project(&path);
    let root = project.as_deref().or(path.parent()).unwrap_or(Path::new("/"));
    let uri = file_uri(&path);
    let start = || -> Result<LspSession, LspError> {
        let mut sess = LspSession::start(tc, &file_uri(root))?;
        sess.did_open(&uri, &source)?;
        if project.is_some() {
            sess.load_modules(&uri, &source)?;
        }
        Ok(sess)
    };
    let mut sess = start()?;
    // O `zig build --listen` que o ZLS usa às vezes aborta com vários rodando ao
    // mesmo tempo: uma segunda tentativa separa isso de um build.zig com erro.
    if sess.build == BuildLoad::Failed {
        sess = start()?;
    }
    Ok((sess, OpenFile { path, uri, source, project }))
}

/// Um ponto do código, com linha e coluna base 1 (coluna em bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// A linha de código, sem o recuo.
    pub text: String,
}

/// Teto de ocorrências do nome conferidas no ZLS.
const MAX_OCCURRENCES: usize = 2000;
/// Teto de caracteres da linha de código mostrada em um [`Place`].
const MAX_PLACE_CHARS: usize = 160;

/// Resultado de `references`: usos confirmados e os que o ZLS não resolveu.
#[derive(Debug, Serialize)]
pub struct References {
    pub name: String,
    pub definition: Place,
    pub references: Vec<Place>,
    /// Ocorrências do mesmo nome cujo destino o ZLS não soube dizer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<Place>,
    /// Havia ocorrências demais: a lista está incompleta.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Presente quando faltam usos porque o `build.zig` não carregou.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Tentativas de `references` quando a carga do `build.zig` falha no meio.
const REFERENCES_ATTEMPTS: usize = 3;

/// Caminho de um URI `file://`.
fn uri_path(uri: &str) -> Option<PathBuf> {
    let bytes = uri.strip_prefix("file://")?.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| bytes.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

fn place(path: &Path, source: &str, line: u32, column: u32) -> Place {
    let text = source.lines().nth(line.saturating_sub(1) as usize).unwrap_or_default().trim();
    Place { file: path.display().to_string(), line, column, text: text.chars().take(MAX_PLACE_CHARS).collect() }
}

/// Destino da definição do símbolo: arquivo, linha e coluna base 1 em bytes.
type Target = (PathBuf, u32, u32);

impl LspSession {
    /// Para onde aponta o símbolo na posição base 1 dada (coluna em bytes).
    fn definition_at(
        &mut self, uri: &str, source: &str, line: u32, column: u32, texts: &mut HashMap<PathBuf, String>,
    ) -> Result<Option<Target>, LspError> {
        let (l, c) = byte_pos_to_utf16(source, line, column);
        let resp = self.request(
            "textDocument/definition",
            json!({"textDocument": {"uri": uri}, "position": {"line": l, "character": c}}),
        )?;
        let found = match &resp["result"] {
            Value::Array(items) => items.first().cloned().unwrap_or_default(),
            other => other.clone(),
        };
        let Some(path) = found["uri"].as_str().and_then(uri_path) else { return Ok(None) };
        let start = &found["range"]["start"];
        let (Some(l), Some(c)) = (start["line"].as_u64(), start["character"].as_u64()) else {
            return Ok(None);
        };
        let text = texts
            .entry(path.clone())
            .or_insert_with(|| std::fs::read_to_string(&path).unwrap_or_default());
        let src_line = text.lines().nth(l as usize).unwrap_or_default();
        let mut units = 0;
        let column = src_line
            .char_indices()
            .find(|(_, ch)| {
                let here = units >= c;
                units += ch.len_utf16() as u64;
                here
            })
            .map_or(src_line.len(), |(i, _)| i);
        Ok(Some((path, l as u32 + 1, column as u32 + 1)))
    }
}

fn no_symbol(open: &OpenFile, line: u32, column: u32, note: &str) -> LspError {
    LspError::NotFound(format!("{}{note}", format_no_hover(&open.source, line, column)))
}

/// Onde o símbolo da posição dada foi declarado.
pub fn definition(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<Place, LspError> {
    let (mut sess, open) = open_file(tc, file_arg)?;
    let mut texts = HashMap::new();
    let found = sess.definition_at(&open.uri, &open.source, line, column, &mut texts)?;
    let note = sess.build_note();
    sess.close();
    let (path, l, c) = found.ok_or_else(|| no_symbol(&open, line, column, note))?;
    Ok(place(&path, &texts[&path], l, c))
}

/// Usos do símbolo no projeto inteiro (em arquivo solto, nele e no que ele
/// importa). O `references` do ZLS deixa de fora usos em outros arquivos, então
/// cada ocorrência do nome é conferida pela definição dela.
///
/// O `build.zig` pode só ser carregado ao abrir outro arquivo do projeto, e essa
/// carga às vezes aborta com o computador ocupado: nesse caso, tenta de novo.
pub fn references(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<References, LspError> {
    let mut refs = references_once(tc, file_arg, line, column)?;
    for _ in 1..REFERENCES_ATTEMPTS {
        if refs.warning.is_none() {
            break;
        }
        refs = references_once(tc, file_arg, line, column)?;
    }
    Ok(refs)
}

fn references_once(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<References, LspError> {
    let (mut sess, open) = open_file(tc, file_arg)?;
    let mut texts = HashMap::new();
    let name = scan::ident_under(&open.source, line, column)
        .ok_or_else(|| no_symbol(&open, line, column, ""))?;
    let target = sess
        .definition_at(&open.uri, &open.source, line, column, &mut texts)?
        .ok_or_else(|| no_symbol(&open, line, column, sess.build_note()))?;
    let definition = place(&target.0, &texts[&target.0], target.1, target.2);
    if let Some(real) = scan::declared_name(&texts[&target.0], target.1, target.2).filter(|n| *n != name) {
        return Err(LspError::NotFound(format!(
            "'{name}' é outro nome para '{real}', declarado em {}:{}:{}. Repita o pedido nessa posição.",
            definition.file, definition.line, definition.column
        )));
    }
    let mut files = match &open.project {
        Some(root) => scan::zig_files(root).map_err(|e| LspError::Io(e.to_string()))?,
        None => scan::reachable_files(std::slice::from_ref(&open.path)).into_iter().collect(),
    };
    files.sort();
    let (mut found, mut unverified) = (Vec::new(), Vec::new());
    let (mut checked, mut truncated) = (0, false);
    'files: for path in files {
        let Ok(source) = std::fs::read_to_string(&path) else { continue };
        let spots = scan::ident_positions(&source, &name);
        if spots.is_empty() {
            continue;
        }
        let uri = file_uri(&path);
        if path != open.path {
            sess.did_open(&uri, &source)?;
            if open.project.is_some() {
                sess.load_modules(&uri, &source)?;
            }
        }
        for (l, c) in spots {
            checked += 1;
            if checked > MAX_OCCURRENCES {
                truncated = true;
                break 'files;
            }
            match sess.definition_at(&uri, &source, l, c, &mut texts)? {
                Some(t) if t == target => found.push(place(&path, &source, l, c)),
                Some(_) => {}
                None => unverified.push(place(&path, &source, l, c)),
            }
        }
    }
    let warning = (sess.build == BuildLoad::Failed && !unverified.is_empty()).then(|| {
        "O ZLS não conseguiu carregar o build.zig: faltam usos, listados em \"unverified\". Confira com zig_build."
            .to_string()
    });
    sess.close();
    Ok(References { name, definition, references: found, unverified, truncated, warning })
}

/// Resultado de `rename`.
#[derive(Debug, Serialize)]
pub struct Rename {
    pub applied: bool,
    pub from: String,
    pub to: String,
    pub edits: Vec<Place>,
    /// Ocorrências que o ZLS não resolveu e que não foram trocadas.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<Place>,
    /// Por que `apply` seria recusado.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Primeiro erro que o `zig ast-check` acusa no texto, se houver.
fn ast_error(tc: &Toolchain, text: &str) -> Result<Option<String>, LspError> {
    let fail = |e: std::io::Error| LspError::Io(format!("Falha ao rodar zig ast-check: {e}"));
    let mut child = Command::new(&tc.zig)
        .args(["ast-check", "--color", "off"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fail)?;
    // O ast-check lê a entrada inteira antes de escrever: não há impasse.
    let sent = child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(text.as_bytes()));
    let out = child.wait_with_output().map_err(fail)?;
    sent.map_err(fail)?;
    if out.status.success() {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr.lines().find(|l| l.contains(": error: ")).unwrap_or("erro desconhecido");
    Ok(Some(first.trim_start_matches("<stdin>:").to_string()))
}

/// Renomeia um símbolo do usuário em todos os usos confirmados. Sem `apply`,
/// só mostra o que mudaria. Recusa gravar se faltam usos por causa do
/// `build.zig` ou se o nome novo colide com outro.
pub fn rename(
    tc: &Toolchain, file_arg: &str, line: u32, column: u32, new_name: &str, apply: bool,
) -> Result<Rename, LspError> {
    let refuse = |m: String| Err(LspError::InvalidType(m));
    if !scan::is_valid_name(new_name) {
        return refuse(format!("Nome inválido: '{new_name}'. Use um identificador Zig que não seja palavra reservada."));
    }
    let refs = references(tc, file_arg, line, column)?;
    if refs.truncated {
        return refuse(format!("'{}' aparece vezes demais para renomear com segurança.", refs.name));
    }
    if !refs.references.iter().any(|r| r.file == refs.definition.file) {
        return refuse(format!(
            "'{}' é declarado fora do projeto, em {}: não dá para renomear.",
            refs.name, refs.definition.file
        ));
    }
    let mut by_file: HashMap<&str, Vec<(u32, u32)>> = HashMap::new();
    for r in &refs.references {
        by_file.entry(&r.file).or_default().push((r.line, r.column));
    }
    // Monta e confere tudo antes de gravar, para não parar no meio.
    let mut warning = refs.warning;
    let mut ready = Vec::new();
    for (file, spots) in by_file {
        let old = std::fs::read_to_string(file)
            .map_err(|e| LspError::Io(format!("Falha ao ler {file}: {e}")))?;
        let Some(new) = scan::replace_idents(&old, &spots, &refs.name, new_name) else {
            return Err(LspError::Io(format!("{file} mudou durante a renomeação; nada foi alterado.")));
        };
        if warning.is_none() {
            // Um arquivo que já tinha erro não diz nada sobre o nome novo.
            if let Some(error) = ast_error(tc, &new)? {
                if ast_error(tc, &old)?.is_none() {
                    warning = Some(format!("O nome '{new_name}' quebraria o código: {file}:{error}"));
                }
            }
        }
        ready.push((file, new));
    }
    if apply {
        if let Some(reason) = warning {
            return refuse(format!("{reason}\nNada foi alterado."));
        }
        for (file, text) in ready {
            std::fs::write(file, text)
                .map_err(|e| LspError::Io(format!("Falha ao gravar {file}: {e}")))?;
        }
    }
    Ok(Rename {
        applied: apply,
        from: refs.name,
        to: new_name.to_string(),
        edits: refs.references,
        unverified: refs.unverified,
        warning,
    })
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
        assert_eq!(hover_text(&markup).as_deref(), Some("fn soma() u32"));
        let string = json!({"contents": "const x: u32"});
        assert_eq!(hover_text(&string).as_deref(), Some("const x: u32"));
        let lista = json!({"contents": ["fn f()", {"kind": "markdown", "value": "doc"}]});
        assert_eq!(hover_text(&lista).as_deref(), Some("fn f()\n\ndoc"));
    }

    #[test]
    fn hover_vazio_devolve_none_e_mensagem_mostra_linha_de_codigo() {
        assert_eq!(hover_text(&json!({"contents": null})), None);
        assert_eq!(hover_text(&json!({})), None);
        assert_eq!(hover_text(&json!({"contents": {"kind": "plaintext", "value": "  "}})), None);

        let src = "const a = 1;\nconst b = soma(1, 2);\n";
        let msg = format_no_hover(src, 2, 1);
        assert!(msg.contains("linha 2, coluna 1"), "{msg}");
        assert!(msg.contains("const b = soma(1, 2);"), "{msg}");

        let fora = format_no_hover(src, 9, 1);
        assert!(fora.contains("2 linhas"), "{fora}");
    }

    #[test]
    fn byte_pos_to_utf16_converte_base_1_com_acentos_emoji_e_meio_de_caractere() {
        let line = "    _ = \"é ☃ 😀\"; naoexiste(r);";
        // 'n' de naoexiste está no byte 23 -> coluna 24 (base 1), que em UTF-16 é 18.
        let byte_n = line.find("naoexiste").unwrap();
        assert_eq!(byte_n + 1, 24);
        assert_eq!(byte_pos_to_utf16(line, 1, 24), (0, 18));

        // No meio do emoji '😀' (bytes 16..20): recua para o início dele (byte 16 -> UTF-16 13).
        let byte_emoji = line.find('😀').unwrap();
        assert_eq!(byte_emoji, 16);
        let expected_before_emoji = line[..byte_emoji].encode_utf16().count() as u32;
        assert_eq!(byte_pos_to_utf16(line, 1, (byte_emoji + 2) as u32), (0, expected_before_emoji));
        assert_eq!(byte_pos_to_utf16(line, 1, (byte_emoji + 3) as u32), (0, expected_before_emoji));
        assert_eq!(byte_pos_to_utf16(line, 1, (byte_emoji + 4) as u32), (0, expected_before_emoji));

        // Coluna além do fim da linha não entra em pânico.
        let full_utf16 = line.encode_utf16().count() as u32;
        assert_eq!(byte_pos_to_utf16(line, 1, 999), (0, full_utf16));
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
    fn format_members_limita_linha_em_200_mas_traz_assinatura_inteira_com_filtro_ate_5() {
        let big_err = format!("error{{{}}}", (0..40).map(|i| format!("ErroLongoNumero{i:02}")).collect::<Vec<_>>().join(","));
        assert!(big_err.len() > 300);
        let items = vec![CompletionItem {
            label: "HugeError".into(),
            kind: Some(22),
            detail: Some(big_err.clone()),
            documentation: Some("Long error set.".into()),
        }];
        let unfiltered = format_members("std.Demo", &items, None);
        for line in unfiltered.lines() {
            assert!(
                line.chars().count() <= MAX_MEMBER_LINE_CHARS,
                "linha > 200 ({}): {line}",
                line.chars().count()
            );
        }
        assert!(unfiltered.contains("..."), "{unfiltered}");

        let filtered = format_members("std.Demo", &items, Some("HugeError"));
        assert!(filtered.contains(&big_err), "assinatura filtrada foi cortada:\n{filtered}");
    }

    #[test]
    fn format_members_tira_comentarios_e_cai_para_nomes_acima_de_12000() {
        // 1) Com comentários passa de 12000, sem comentários cabe em 12000;
        //    quem está descontinuado mantém "// descontinuado" (com frase original se couber em 200).
        let mut medium: Vec<CompletionItem> = (0..95)
            .map(|i| CompletionItem {
                label: format!("funcaoMedia{i:03}"),
                kind: Some(KIND_FUNCTION),
                detail: Some("fn (a: usize, b: usize) usize".into()),
                documentation: Some("Explicação longa o bastante para estourar o teto quando repetida muitas vezes seguidas.".into()),
            })
            .collect();
        medium.push(CompletionItem {
            label: "antigaCurta".into(),
            kind: Some(KIND_FUNCTION),
            detail: Some("fn (x: u8) void".into()),
            documentation: Some("Deprecated; use `novaCurta`.".into()),
        });
        medium.push(CompletionItem {
            label: "antigaLonga".into(),
            kind: Some(KIND_FUNCTION),
            detail: Some(format!("fn (a: {}, b: u8) void", "T".repeat(160))),
            documentation: Some("Deprecated; use `novaLonga` com uma frase bem comprida.".into()),
        });
        let out_med = format_members("std.Medium", &medium, None);
        assert!(out_med.chars().count() <= MAX_MEMBERS_TOTAL_CHARS, "len={}", out_med.chars().count());
        assert!(!out_med.contains("Explicação longa"), "deveria ter tirado comentários comuns");
        assert!(out_med.contains("fn funcaoMedia000("), "deveria manter assinaturas");
        assert!(
            out_med.contains("fn antigaCurta(x: u8) void  // descontinuado: Deprecated; use `novaCurta`."),
            "falta frase original no descontinuado curto:\n{out_med}"
        );
        let longa_line = out_med
            .lines()
            .find(|l| l.contains("antigaLonga"))
            .unwrap();
        assert!(longa_line.ends_with("  // descontinuado"), "linha longa: {longa_line}");
        for line in out_med.lines() {
            assert!(
                line.chars().count() <= MAX_MEMBER_LINE_CHARS,
                "linha > 200 ({}): {line}",
                line.chars().count()
            );
        }

        // 2) Nem só as assinaturas das funções cabem em 12000 -> só nomes por seção + dica de filter.
        let huge: Vec<CompletionItem> = (0..700)
            .map(|i| {
                let is_fn = i % 2 == 0;
                CompletionItem {
                    label: format!("sym{i:03}"),
                    kind: Some(if is_fn { KIND_FUNCTION } else { 22 }),
                    detail: Some(if is_fn {
                        "fn (a: usize, b: usize, c: usize, d: usize) !usize".into()
                    } else {
                        "struct { campo_a: usize, campo_b: usize, campo_c: usize }".into()
                    }),
                    documentation: None,
                }
            })
            .collect();
        let out_huge = format_members("std.Huge", &huge, None);
        assert!(out_huge.contains("funções:\n  sym000, sym002,"), "{}", &out_huge[..200]);
        assert!(out_huge.contains("tipos e constantes:\n  sym001, sym003,"), "{out_huge}");
        assert!(out_huge.contains("filter"), "falta dica de filter: {out_huge}");
        for line in out_huge.lines() {
            assert!(
                line.chars().count() <= MAX_MEMBER_LINE_CHARS,
                "linha > 200 ({}): {line}",
                line.chars().count()
            );
        }
    }

    #[test]
    fn format_members_encurta_por_etapas_antes_de_cair_para_nomes() {
        let item = |label: String, kind, detail: String, doc: Option<&str>| CompletionItem {
            label,
            kind: Some(kind),
            detail: Some(detail),
            documentation: doc.map(Into::into),
        };
        let teto = |texto: &str| {
            assert!(texto.chars().count() <= MAX_MEMBERS_TOTAL_CHARS, "len={}", texto.chars().count());
            assert!(texto.lines().all(|l| l.chars().count() <= MAX_MEMBER_LINE_CHARS), "{texto}");
        };
        let antigas = |n: usize| {
            (0..n).map(move |i| {
                item(format!("antiga{i:03}"), KIND_FUNCTION, "fn (a: usize, b: usize) usize".into(),
                    Some("Deprecated in favor of `outraFuncaoComNomeBemComprido`."))
            })
        };

        // Só as frases dos descontinuados estouram: fica o aviso curto.
        let frases: Vec<_> = antigas(130).collect();
        let texto = format_members("std.Frases", &frases, None);
        teto(&texto);
        assert!(texto.contains("  fn antiga000(a: usize, b: usize) usize  // descontinuado\n"), "{texto}");
        assert!(!texto.contains("outraFuncao") && !texto.contains("Muitos membros"), "{texto}");

        // Nem assim cabe: as funções de uso comum mantêm a assinatura e o resto vira nome.
        let mut mistura: Vec<_> = antigas(60).collect();
        mistura.push(item("sleep".into(), KIND_FUNCTION, "fn (io: Io) void".into(), Some("Dorme.")));
        mistura.push(item("campo".into(), KIND_FIELD, "u8".into(), None));
        for i in 0..60 {
            mistura.push(item(format!("failing{i:02}"), KIND_FUNCTION,
                "fn (userdata: ?*anyopaque, dir: Dir, sub_path: []const u8) void".into(), None));
            mistura.push(item(format!("Erro{i:02}"), 22, format!("error{{{}}}", "Aa,".repeat(50)), None));
        }
        let texto = format_members("std.Mistura", &mistura, None);
        teto(&texto);
        for parte in [
            "campos:\n  campo: u8\n",
            "funções:\n  fn sleep(io: Io) void\n",
            "funções descontinuadas:\n  antiga000, antiga001,",
            "implementações internas de vtable:\n  failing00, failing01,",
            "tipos e constantes:\n  Erro00, Erro01,",
            "(182 no total)",
            "filter",
        ] {
            assert!(texto.contains(parte), "falta {parte:?} em:\n{texto}");
        }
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

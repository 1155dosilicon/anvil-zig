// anvil-zig: modulo-verificado
//! Cliente LSP mínimo sobre stdio para o ZLS instalado.
//!
//! Hoje só `hover`: abre o ZLS, faz o handshake LSP (initialize →
//! initialized → didOpen), pede `textDocument/hover` na posição dada e
//! encerra a sessão (shutdown → exit). Posições seguem a convenção LSP:
//! linha e coluna base 0, coluna em unidades UTF-16.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::toolchain::Toolchain;

/// Orçamento total de uma sessão de hover (partida do ZLS + análise).
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// Falhas de uma sessão LSP.
#[derive(Debug)]
pub enum HoverError {
    /// Falha de I/O (spawn do ZLS, leitura do arquivo, pipes).
    Io(String),
    /// O ZLS respondeu com erro ou fechou a conexão inesperadamente.
    Protocol(String),
    /// O ZLS não respondeu dentro do orçamento de tempo.
    Timeout,
}

impl std::fmt::Display for HoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HoverError::Io(msg) => write!(f, "{msg}"),
            HoverError::Protocol(msg) => write!(f, "{msg}"),
            HoverError::Timeout => write!(
                f,
                "ZLS não respondeu dentro de {} segundos.",
                SESSION_TIMEOUT.as_secs()
            ),
        }
    }
}

/// URI `file://` com percent-encoding dos bytes fora do conjunto seguro.
fn file_uri(path: &Path) -> String {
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
fn wait_response(rx: &mpsc::Receiver<Value>, id: u64, deadline: Instant) -> Result<Value, HoverError> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HoverError::Timeout);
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
                    return Err(HoverError::Protocol(format!("ZLS respondeu com erro: {message}")));
                }
                return Ok(msg);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(HoverError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(HoverError::Protocol(
                    "ZLS fechou a saída antes de responder.".into(),
                ));
            }
        }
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

/// Conversa LSP completa sobre o ZLS já iniciado. Erros daqui não matam
/// o processo filho: quem chamou mata e colhe o status.
fn session(
    child: &mut Child,
    uri: &str,
    root_uri: &str,
    text: &str,
    zig_exe: &str,
    line: u32,
    column: u32,
) -> Result<String, HoverError> {
    let deadline = Instant::now() + SESSION_TIMEOUT;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| HoverError::Io("Sem stdin do ZLS.".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| HoverError::Io("Sem stdout do ZLS.".into()))?;
    let rx = spawn_reader(stdout);

    let io = |e: std::io::Error| HoverError::Io(format!("Falha ao falar com o ZLS: {e}"));

    write_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {},
                "initializationOptions": { "zig_exe_path": zig_exe },
            }
        }),
    )
    .map_err(io)?;
    wait_response(&rx, 1, deadline)?;

    write_message(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .map_err(io)?;
    write_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri, "languageId": "zig", "version": 1, "text": text,
                }
            }
        }),
    )
    .map_err(io)?;
    write_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": column },
            }
        }),
    )
    .map_err(io)?;
    let resp = wait_response(&rx, 2, deadline)?;
    let text = hover_text(&resp["result"]);

    // Encerramento educado; falhas aqui não invalidam o hover obtido.
    let _ = write_message(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "shutdown", "params": null}),
    );
    let _ = wait_response(&rx, 3, Instant::now() + Duration::from_secs(5));
    let _ = write_message(
        &mut stdin,
        &json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
    );
    Ok(text)
}

/// Hover do ZLS sobre `file_arg` na linha e coluna dadas (base 0, coluna
/// em unidades UTF-16, como no LSP). Devolve o texto do hover.
pub fn hover(tc: &Toolchain, file_arg: &str, line: u32, column: u32) -> Result<String, HoverError> {
    let file = std::fs::canonicalize(file_arg)
        .map_err(|_| HoverError::Io(format!("Arquivo não encontrado: {file_arg}")))?;
    let text = std::fs::read_to_string(&file)
        .map_err(|e| HoverError::Io(format!("Falha ao ler {}: {e}", file.display())))?;
    let uri = file_uri(&file);
    let root_uri = file_uri(file.parent().unwrap_or(Path::new("/")));
    let zig_exe = tc.zig.display().to_string();

    let mut child = Command::new(&tc.zls)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| HoverError::Io(format!("Falha ao iniciar {}: {e}", tc.zls.display())))?;

    let result = session(&mut child, &uri, &root_uri, &text, &zig_exe, line, column);
    let _ = child.kill();
    let _ = child.wait();
    result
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
}
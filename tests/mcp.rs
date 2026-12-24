//! Testes de ponta a ponta do servidor MCP (`anvil-zig mcp`): uma sessão
//! por stdin/stdout com initialize, tools/list e tools/call, usando a
//! toolchain real quando disponível.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_anvil-zig");

mod comum;
use comum::toolchain_home;

fn toolchain_available() -> bool {
    toolchain_home().join("zig-0.17.1/zig").is_file()
}

/// Diretório temporário único com arquivos .zig de teste.
fn zig_project(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-zig-src-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (name, content) in files {
        fs::write(dir.join(name), content).unwrap();
    }
    dir
}

/// Envia as mensagens uma a uma, esperando a resposta de cada pedido como faz
/// um cliente comum, fecha o stdin e coleta as respostas.
fn mcp_session(messages: &[Value], home: &Path) -> Vec<Value> {
    let mut child = Command::new(BIN)
        .arg("mcp")
        .env("ANVIL_ZIG_HOME", home)
        .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut responses = Vec::new();
    let mut read_one = || -> Option<Value> {
        let mut line = String::new();
        (stdout.read_line(&mut line).unwrap() > 0)
            .then(|| serde_json::from_str(&line).unwrap_or_else(|e| panic!("linha não é JSON: {e}\n{line}")))
    };
    for msg in messages {
        writeln!(stdin, "{msg}").unwrap();
        let batch = msg.as_array().is_some_and(|b| b.is_empty() || b.iter().any(|m| m.get("id").is_some()));
        if batch || msg.get("id").is_some() {
            responses.push(read_one().expect("o servidor encerrou sem responder"));
        }
    }
    drop(stdin); // EOF → servidor encerra
    responses.extend(std::iter::from_fn(read_one));
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    responses
}

fn initialize_msg() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "teste-integracao", "version": "0"}
        }
    })
}

fn call_msg(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
}

/// Texto do primeiro conteúdo de um resultado de tools/call.
fn tool_text(resp: &Value) -> &str {
    resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("resultado sem conteúdo textual: {resp}"))
}

/// Diagnósticos embutidos no texto de um resultado de tools/call.
fn tool_diags(resp: &Value) -> Value {
    let text = tool_text(resp);
    serde_json::from_str(text).unwrap_or_else(|e| panic!("texto não é JSON: {e}\n{text}"))
}

const OK_ZIG: &str = concat!(
    "pub fn main() void {}\n",
    "const std = @import(\"std\");\n",
    "test \"ok\" {\n    try std.testing.expect(1 + 1 == 2);\n}\n",
);
const BAD_ZIG: &str = "pub fn main() void {\n    const x: u8 = 300;\n    _ = x;\n}\n";
const BAD_TEST_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"falha\" {\n    try std.testing.expect(1 + 1 == 3);\n}\n",
);
const UGLY_ZIG: &str = "const  x=1;\npub fn main() void {}\n";
const SYNTAX_ERR_ZIG: &str = "pub fn main() void {\n    const x = ;\n}\n";
// API do Zig 0.17.1: main recebe std.process.Init e a escrita usa
// std.Io.File.writerStreaming (não existem std.posix.write/std.time.sleep).
const RUN_OK_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "pub fn main(init: std.process.Init) !void {\n",
    "    var buf: [64]u8 = undefined;\n",
    "    var w = std.Io.File.stdout().writerStreaming(init.io, &buf);\n",
    "    try w.interface.writeAll(\"ola stdout\\n\");\n",
    "    try w.flush();\n",
    "    var ebuf: [64]u8 = undefined;\n",
    "    var ew = std.Io.File.stderr().writerStreaming(init.io, &ebuf);\n",
    "    try ew.interface.writeAll(\"ola stderr\\n\");\n",
    "    try ew.flush();\n",
    "}\n",
);
const RUN_EXIT3_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "pub fn main() void {\n    std.process.exit(3);\n}\n",
);
const RUN_LOOP_ZIG: &str = "pub fn main() void {\n    while (true) {}\n}\n";

#[test]
fn sessao_completa_initialize_list_e_calls() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project(
        "mcp-e2e",
        &[("ok.zig", OK_ZIG), ("bad.zig", BAD_ZIG), ("badtest.zig", BAD_TEST_ZIG)],
    );
    let ok = dir.join("ok.zig");
    let bad = dir.join("bad.zig");
    let badtest = dir.join("badtest.zig");
    let home = toolchain_home();

    let messages = vec![
        initialize_msg(),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        call_msg(3, "zig_doctor", json!({})),
        call_msg(4, "zig_build", json!({"file": ok.to_str().unwrap()})),
        call_msg(5, "zig_build", json!({"file": bad.to_str().unwrap()})),
        call_msg(6, "zig_test", json!({"file": ok.to_str().unwrap()})),
        call_msg(7, "zig_test", json!({"file": badtest.to_str().unwrap()})),
        call_msg(8, "ferramenta_inexistente", json!({})),
    ];
    let responses = mcp_session(&messages, &home);
    // A notificação não gera resposta: 9 mensagens → 8 respostas.
    assert_eq!(responses.len(), 8, "respostas: {responses:?}");
    for (i, resp) in responses.iter().enumerate() {
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], (i + 1) as u64);
    }

    // initialize
    let init = &responses[0]["result"];
    assert_eq!(init["protocolVersion"], "2024-11-05");
    assert_eq!(init["serverInfo"]["name"], "anvil-zig");
    assert!(init["capabilities"]["tools"].is_object());

    // tools/list
    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec!["zig_doctor", "zig_build", "zig_test", "zig_fmt", "zig_run", "zig_search", "zig_members", "zig_scan", "zig_langref", "zig_cards", "zig_notes", "zig_hover", "zig_definition", "zig_references", "zig_rename"]
    );

    // zig_doctor
    let doctor = &responses[2];
    assert_eq!(doctor["result"]["isError"], false, "resposta: {doctor}");
    let text = tool_text(doctor);
    assert!(text.contains("Zig 0.17.1"), "texto: {text}");
    assert!(text.contains("ZLS 0.17.1"), "texto: {text}");

    // zig_build ok
    let build_ok = &responses[3];
    assert_eq!(build_ok["result"]["isError"], false, "resposta: {build_ok}");
    assert_eq!(tool_diags(build_ok), json!([]));

    // zig_build com erro de compilação
    let build_bad = &responses[4];
    assert_eq!(build_bad["result"]["isError"], true, "resposta: {build_bad}");
    let diags = tool_diags(build_bad);
    let d = diags
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["message"].as_str().unwrap().contains("cannot represent"))
        .unwrap_or_else(|| panic!("diagnóstico esperado ausente: {diags}"));
    assert_eq!(d["file"].as_str().unwrap(), bad.to_str().unwrap());
    assert_eq!(d["line"].as_u64(), Some(2));

    // zig_test ok
    let test_ok = &responses[5];
    assert_eq!(test_ok["result"]["isError"], false, "resposta: {test_ok}");
    assert_eq!(tool_diags(test_ok), json!([]));

    // zig_test com falha de teste
    let test_bad = &responses[6];
    assert_eq!(test_bad["result"]["isError"], true, "resposta: {test_bad}");
    let diags = tool_diags(test_bad);
    let diags = diags.as_array().unwrap();
    assert_eq!(diags.len(), 1, "diags: {diags:?}");
    assert_eq!(diags[0]["file"].as_str().unwrap(), badtest.to_str().unwrap());
    assert_eq!(diags[0]["line"].as_u64(), Some(3));
    assert!(diags[0]["message"].as_str().unwrap().contains("TestUnexpectedResult"));

    // ferramenta desconhecida → erro de protocolo -32602
    assert_eq!(responses[7]["error"]["code"], -32602);

    // Nenhum artefato deixado ao lado dos fontes.
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sem_toolchain_calls_reportam_erro_mas_servidor_continua() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-mcp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_doctor", json!({})),
        call_msg(3, "zig_build", json!({"file": "x.zig"})),
        call_msg(4, "zig_search", json!({"name": "ArrayList"})),
        call_msg(5, "zig_members", json!({"type": "std.process.Init"})),
        call_msg(6, "zig_langref", json!({"term": "comptime"})),
        call_msg(7, "zig_hover", json!({"file": "x.zig", "line": 1, "column": 1})),
        json!({"jsonrpc": "2.0", "id": 8, "method": "ping"}),
    ];
    let responses = mcp_session(&messages, &home);
    assert_eq!(responses.len(), 8);
    assert!(responses[0]["result"]["serverInfo"].is_object());
    for resp in &responses[1..7] {
        assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
        assert!(tool_text(resp).contains("Toolchain não encontrada"), "resposta: {resp}");
    }
    // O servidor não morre com a falha: continua respondendo.
    assert_eq!(responses[7]["result"], json!({}));
}

#[test]
fn arquivo_inexistente_vira_resultado_de_erro() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_test", json!({"file": "/tmp/nao-existe-anvil-zig/mcp.zig"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    assert!(tool_text(resp).contains("Arquivo não encontrado"), "resposta: {resp}");
}

#[test]
fn zig_fmt_formata_no_lugar_e_reporta_erro_de_sintaxe() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("mcp-fmt", &[("ugly.zig", UGLY_ZIG), ("broken.zig", SYNTAX_ERR_ZIG)]);
    let ugly = dir.join("ugly.zig");
    let broken = dir.join("broken.zig");
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_fmt", json!({"file": ugly.to_str().unwrap()})),
        call_msg(3, "zig_fmt", json!({"file": ugly.to_str().unwrap()})),
        call_msg(4, "zig_fmt", json!({"file": broken.to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);

    // Primeira chamada: arquivo reescrito no lugar.
    let first = &responses[1];
    assert_eq!(first["result"]["isError"], false, "resposta: {first}");
    let payload = tool_diags(first);
    assert_eq!(payload["changed"], true);
    assert_eq!(payload["diagnostics"], json!([]));
    let formatted = fs::read_to_string(&ugly).unwrap();
    assert!(formatted.contains("const x = 1;"), "conteúdo: {formatted}");

    // Segunda chamada: nada a mudar.
    let second = &responses[2];
    assert_eq!(second["result"]["isError"], false, "resposta: {second}");
    assert_eq!(tool_diags(second)["changed"], false);

    // Erro de sintaxe: isError com diagnóstico localizado, arquivo intacto.
    let bad = &responses[3];
    assert_eq!(bad["result"]["isError"], true, "resposta: {bad}");
    let payload = tool_diags(bad);
    assert_eq!(payload["changed"], false);
    let diags = payload["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty(), "payload: {payload}");
    assert_eq!(diags[0]["file"].as_str().unwrap(), broken.to_str().unwrap());
    assert_eq!(diags[0]["line"].as_u64(), Some(2));
    assert_eq!(fs::read_to_string(&broken).unwrap(), SYNTAX_ERR_ZIG);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_run_captura_saida_e_codigo_de_saida() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("mcp-run", &[("ok.zig", RUN_OK_ZIG), ("exit3.zig", RUN_EXIT3_ZIG)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.join("ok.zig").to_str().unwrap()})),
        call_msg(3, "zig_run", json!({"file": dir.join("exit3.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    let ok = &responses[1];
    assert_eq!(ok["result"]["isError"], false, "resposta: {ok}");
    let payload = tool_diags(ok);
    assert_eq!(payload["exit_code"], 0);
    assert_eq!(payload["timed_out"], false);
    assert_eq!(payload["stdout"], "ola stdout\n");
    assert_eq!(payload["stderr"], "ola stderr\n");
    assert_eq!(payload["diagnostics"], json!([]));

    let exit3 = &responses[2];
    assert_eq!(exit3["result"]["isError"], true, "resposta: {exit3}");
    let payload = tool_diags(exit3);
    assert_eq!(payload["exit_code"], 3);
    assert_eq!(payload["timed_out"], false);

    // Nenhum artefato deixado ao lado dos fontes.
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_run_timeout_mata_programa_em_loop() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("mcp-run-timeout", &[("loop.zig", RUN_LOOP_ZIG)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({
            "file": dir.join("loop.zig").to_str().unwrap(),
            "timeout_ms": 500
        })),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["timed_out"], true);
    assert_eq!(payload["exit_code"], Value::Null);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_run_erro_de_compilacao_e_arquivo_inexistente() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("mcp-run-bad", &[("bad.zig", BAD_ZIG)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.join("bad.zig").to_str().unwrap()})),
        call_msg(3, "zig_run", json!({"file": "/tmp/nao-existe-anvil-zig/run.zig"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    let bad = &responses[1];
    assert_eq!(bad["result"]["isError"], true, "resposta: {bad}");
    let payload = tool_diags(bad);
    assert_eq!(payload["exit_code"], Value::Null);
    assert_eq!(payload["stderr"], "", "stderr deveria ser vazio quando os diagnósticos foram entendidos: {payload}");
    let diags = payload["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["message"].as_str().unwrap().contains("cannot represent")),
        "diags: {diags:?}"
    );

    let missing = &responses[2];
    assert_eq!(missing["result"]["isError"], true, "resposta: {missing}");
    assert!(tool_text(missing).contains("Arquivo não encontrado"), "resposta: {missing}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_search_encontra_arraylist_na_lib_std() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_search", json!({"name": "ArrayList"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["truncated"], false);
    let matches = payload["matches"].as_array().unwrap();
    assert!(!matches.is_empty(), "payload: {payload}");

    // Todas as ocorrências são declarações pub com o nome exato.
    for m in matches {
        assert!(m["file"].as_str().unwrap().contains("/lib/std/"), "match: {m}");
        assert!(m["line"].as_u64().unwrap() >= 1);
        assert!(m["signature"].as_str().unwrap().contains("ArrayList"), "match: {m}");
        assert!(m["signature"].as_str().unwrap().starts_with("pub "), "match: {m}");
    }

    // A declaração canônica em std.zig, com assinatura e doc completos.
    let canon = matches
        .iter()
        .find(|m| m["file"].as_str().unwrap().ends_with("/lib/std/std.zig"))
        .unwrap_or_else(|| panic!("std.zig ausente nas ocorrências: {matches:?}"));
    assert_eq!(canon["signature"], "pub fn ArrayList(comptime T: type) type");
    let doc = canon["doc"].as_str().unwrap_or_else(|| panic!("doc ausente: {canon}"));
    assert!(doc.contains("contiguous, growable list"), "doc: {doc}");
    assert!(doc.contains("allocator"), "doc: {doc}");
}

#[test]
fn zig_search_nome_desconhecido_devolve_lista_vazia() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_search", json!({"name": "NaoExisteAnvilZig"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["matches"], json!([]));
    assert_eq!(payload["truncated"], false);
}

#[test]
fn zig_langref_encontra_comptime_em_texto_puro() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_langref", json!({"term": "comptime"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let text = tool_text(resp);
    // Texto puro: não é JSON e não contém tags HTML.
    assert!(serde_json::from_str::<Value>(text).is_err(), "texto: {text}");
    assert!(!text.contains("<p>"), "texto: {text}");
    assert!(!text.contains("<span"), "texto: {text}");
    // A seção canônica de comptime, com título e âncora.
    assert!(text.contains("== comptime (#comptime) =="), "texto: {text}");
    assert!(text.contains("compile-time"), "texto: {text}");
}

#[test]
fn zig_langref_termo_desconhecido_nao_e_erro() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_langref", json!({"term": "NaoExisteAnvilZig"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    assert!(tool_text(resp).contains("Nenhum trecho encontrado"), "resposta: {resp}");
}

#[test]
fn zig_langref_term_ausente_ou_vazio_vira_32602() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_langref", json!({})),
        call_msg(3, "zig_langref", json!({"term": "   "})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[1]["error"]["code"], -32602);
    assert_eq!(responses[2]["error"]["code"], -32602);
}

#[test]
fn zig_build_com_api_antiga_traz_ficha() {
    if !toolchain_available() {
        return;
    }
    let old_fs = concat!(
        "const std = @import(\"std\");\n",
        "pub fn main() !void {\n",
        "    const file = try std.fs.cwd().createFile(\"anvil-card.txt\", .{});\n",
        "    defer file.close();\n",
        "    _ = try file.write(\"oi\");\n",
        "}\n",
    );
    let dir = zig_project("build-card", &[("old_fs.zig", old_fs)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": dir.join("old_fs.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert!(payload.is_object(), "payload: {payload}");
    let diags = payload["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty());
    assert!(diags[0]["message"].as_str().unwrap().contains("cwd"));
    let cards = payload["cards"].as_array().unwrap();
    // O erro 'fs' has no member named 'cwd' casa várias fichas (fs-cwd,
    // buffered-reader, fs-file-write, fs-makepath, fs-read-file-alloc):
    // todas as que casam o trigger vêm, na ordem de CARDS, sem repetição.
    assert!(!cards.is_empty(), "payload: {payload}");
    assert_eq!(cards[0]["id"], "fs-cwd");
    let ids: Vec<&str> = cards.iter().map(|c| c["id"].as_str().unwrap()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(ids.len(), sorted.len(), "fichas repetidas: {ids:?}");
    let fs_cwd = cards.iter().find(|c| c["id"] == "fs-cwd").unwrap();
    assert!(fs_cwd["before"].as_str().unwrap().contains("std.fs.cwd"));
    assert!(fs_cwd["after"].as_str().unwrap().contains("std.Io.Dir.cwd"));
    assert!(!fs_cwd["explanation"].as_str().unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_test_com_api_antiga_traz_ficha() {
    if !toolchain_available() {
        return;
    }
    let old_gpa = concat!(
        "const std = @import(\"std\");\n",
        "test \"gpa antigo\" {\n",
        "    var gpa = std.heap.GeneralPurposeAllocator(.{}){};\n",
        "    defer _ = gpa.deinit();\n",
        "}\n",
    );
    let dir = TempDir(zig_project("test-card", &[("old_gpa.zig", old_gpa)]));
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_test", json!({"file": dir.0.join("old_gpa.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert!(payload.is_object(), "payload: {payload}");
    assert!(!payload["diagnostics"].as_array().unwrap().is_empty());
    let cards = payload["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1, "payload: {payload}");
    assert_eq!(cards[0]["id"], "heap-gpa");
    assert!(cards[0]["after"].as_str().unwrap().contains("SafeAllocator"));
}

#[test]
fn zig_build_falha_sem_ficha_mantem_array_de_diagnosticos() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("build-nocard", &[("syntax.zig", SYNTAX_ERR_ZIG)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": dir.join("syntax.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert!(payload.is_array(), "payload: {payload}");
    assert!(!payload.as_array().unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_cards_devolve_fichas_mesmo_sem_toolchain() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-cards-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_cards", json!({})),
        call_msg(3, "zig_cards", json!({"term": "fs-cwd"})),
        call_msg(4, "zig_cards", json!({"term": "std"})),
        call_msg(5, "zig_cards", json!({"term": "nao-existe-anvil-card"})),
    ];
    let responses = mcp_session(&messages, &home);
    assert_eq!(responses.len(), 5);

    // Sem parâmetro: índice compacto em texto (perto de 7 mil chars, bem abaixo de 10 mil).
    let idx_resp = &responses[1];
    assert_eq!(idx_resp["result"]["isError"], false, "resposta: {idx_resp}");
    let index = tool_text(idx_resp);
    assert!(serde_json::from_str::<Value>(index).is_err(), "índice deve ser texto, não JSON");
    assert!(index.chars().count() < 12_000, "índice longo: {}", index.chars().count());
    let card_lines: Vec<&str> = index.lines().take_while(|l| !l.is_empty()).collect();
    assert!(card_lines.len() >= 63, "esperadas >= 63 fichas, vieram {}", card_lines.len());
    let first_five: Vec<&str> = card_lines[..5]
        .iter()
        .map(|l| l.split(':').next().unwrap())
        .collect();
    assert_eq!(first_five, vec!["fs-cwd", "process-args", "heap-gpa", "thread-sleep", "child-run"]);
    assert!(index.contains("zig_cards") && index.contains("term"), "falta instrução no fim:\n{index}");

    // Id exato: traz só aquela ficha inteira em JSON compacto.
    let exact_resp = &responses[2];
    assert_eq!(exact_resp["result"]["isError"], false, "resposta: {exact_resp}");
    let exact_text = tool_text(exact_resp);
    assert_eq!(exact_text.lines().count(), 1, "JSON do MCP deve ser compacto: {exact_text}");
    let exact_arr = tool_diags(exact_resp);
    let arr = exact_arr.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], "fs-cwd");
    assert!(arr[0]["before"].as_str().unwrap().contains("std.fs.cwd"));
    assert!(arr[0]["after"].as_str().unwrap().contains("std.Io.Dir.cwd"));
    assert!(!arr[0]["explanation"].as_str().unwrap().is_empty());
    assert!(!arr[0]["source"].as_str().unwrap().is_empty());

    // Termo amplo: no máximo 8 fichas + linha dizendo quantas ficaram de fora.
    let many_resp = &responses[3];
    assert_eq!(many_resp["result"]["isError"], false, "resposta: {many_resp}");
    let many_text = tool_text(many_resp);
    let (json_line, note_line) = many_text.split_once('\n').expect("esperava linha de omitidas");
    let many_arr: Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(many_arr.as_array().unwrap().len(), 8);
    assert!(note_line.contains("ficaram de fora"), "{note_line}");

    // Nada encontrado: aviso em texto, não é erro.
    let none_resp = &responses[4];
    assert_eq!(none_resp["result"]["isError"], false, "resposta: {none_resp}");
    assert!(tool_text(none_resp).contains("Nenhuma ficha encontrada"));
}

#[test]
fn zig_hover_devolve_assinatura_e_doc_do_zls() {
    if !toolchain_available() || !toolchain_home().join("zls-0.17.1/zls").is_file() {
        return;
    }
    let src = concat!(
        "const std = @import(\"std\");\n",
        "/// Soma dois numeros.\n",
        "pub fn soma(a: u32, b: u32) u32 {\n",
        "    return a + b;\n",
        "}\n",
    );
    let dir = TempDir(zig_project("hover", &[("soma.zig", src)]));
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_hover", json!({
            "file": dir.0.join("soma.zig").to_str().unwrap(),
            "line": 3, "column": 8,
        })),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let text = tool_text(resp);
    assert!(text.contains("fn soma(a: u32, b: u32) u32"), "texto: {text}");
    assert!(text.contains("Soma dois numeros."), "texto: {text}");
}

#[test]
fn zig_hover_parametros_invalidos_viram_32602() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_hover", json!({"file": "x.zig"})),
        call_msg(3, "zig_hover", json!({"file": "x.zig", "line": -1, "column": 1})),
        call_msg(4, "zig_hover", json!({"file": "x.zig", "line": 1, "column": "a"})),
        call_msg(5, "zig_hover", json!({"file": "x.zig", "line": 0, "column": 1})),
        call_msg(6, "zig_hover", json!({"file": "x.zig", "line": 1, "column": 0})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 6);
    for resp in &responses[1..] {
        assert_eq!(resp["error"]["code"], -32602, "resposta: {resp}");
    }
    let m_line0 = responses[4]["error"]["message"].as_str().unwrap();
    assert!(m_line0.contains("line") && m_line0.contains(">= 1"), "{m_line0}");
    let m_col0 = responses[5]["error"]["message"].as_str().unwrap();
    assert!(m_col0.contains("column") && m_col0.contains(">= 1"), "{m_col0}");
}

#[test]
fn mcp_com_argumento_extra_sai_com_2() {
    let out = Command::new(BIN)
        .args(["mcp", "extra"])
        .env("ANVIL_ZIG_HOME", toolchain_home())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig mcp"), "stderr: {stderr}");
}

#[test]
fn initialize_traz_instructions_com_guia_curto() {
    let responses = mcp_session(&[initialize_msg()], &toolchain_home());
    assert_eq!(responses.len(), 1);
    let instructions = responses[0]["result"]["instructions"]
        .as_str()
        .unwrap_or_else(|| panic!("instructions ausente: {}", responses[0]));
    let len = instructions.chars().count();
    assert!(len <= 4000, "instructions com {len} caracteres");
    assert!(instructions.contains("zig_scan"));
    assert!(instructions.contains("zig_members"));
    assert!(instructions.contains("zig_build"));
    assert!(instructions.contains("zig_cards"));
    assert!(instructions.contains("Writergate"));
    assert!(instructions.contains("init.minimal.args"));
    assert!(instructions.contains("init.environ_map"));
}

#[test]
fn zig_notes_encontra_writergate_com_versao_em_texto_puro() {
    // Notas embutidas: funciona mesmo sem toolchain instalada.
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_notes", json!({"term": "writergate"})),
        call_msg(3, "zig_notes", json!({"term": "fingerprint"})),
        call_msg(4, "zig_notes", json!({"term": "NaoExisteAnvilZig"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);

    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let text = tool_text(resp);
    assert!(text.contains("== Zig 0.15.1:"), "texto: {text}");
    assert!(text.to_lowercase().contains("writergate"));
    assert!(!text.contains("<p>"), "texto: {text}");

    let resp = &responses[2];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    assert!(tool_text(resp).contains("== Zig 0.16.0:"), "resposta: {resp}");

    let resp = &responses[3];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    assert!(tool_text(resp).contains("Nenhum trecho encontrado"));
}

#[test]
fn zig_notes_sem_term_ou_vazio_retorna_32602() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_notes", json!({})),
        call_msg(3, "zig_notes", json!({"term": ""})),
        call_msg(4, "zig_notes", json!({"term": 42})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);
    for resp in &responses[1..] {
        assert_eq!(resp["error"]["code"], -32602, "resposta: {resp}");
        assert!(resp["error"]["message"].as_str().unwrap().contains("term"));
    }
}

#[test]
fn zig_search_nome_extinto_devolve_a_ficha() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_search", json!({"name": "argsAlloc"})),
        call_msg(3, "zig_search", json!({"name": "GeneralPurposeAllocator"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);
    for (resp, id) in [(&responses[1], "process-args"), (&responses[2], "heap-gpa")] {
        assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
        let payload = tool_diags(resp);
        assert_eq!(payload["matches"], json!([]), "payload: {payload}");
        let cards = payload["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 1, "payload: {payload}");
        assert_eq!(cards[0]["id"], id);
        assert!(!cards[0]["before"].as_str().unwrap().is_empty());
        assert!(!cards[0]["after"].as_str().unwrap().is_empty());
        assert!(!cards[0]["source"].as_str().unwrap().is_empty());
    }
}

#[test]
fn zig_search_sem_ficha_sugere_nomes_parecidos() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_search", json!({"name": "ArrayLst"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 2);
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["matches"], json!([]));
    assert_eq!(payload["cards"], json!([]));
    let suggestions = payload["suggestions"].as_array().unwrap();
    assert!(!suggestions.is_empty(), "payload: {payload}");
    assert!(suggestions.len() <= 10);
    assert!(
        suggestions.iter().any(|s| s == "ArrayList"),
        "suggestions: {suggestions:?}"
    );
}

// ---------------------------------------------------------------------------
// Modo projeto (build.zig) via MCP: objeto {project, diagnostics}, single,
// timeout e zig_run com campo project.
// ---------------------------------------------------------------------------

const PROJ_BUILD_ZIG: &str = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });
    b.installArtifact(exe);
    const run_cmd = b.addRunArtifact(exe);
    run_cmd.step.dependOn(b.getInstallStep());
    const run_step = b.step("run", "Run");
    run_step.dependOn(&run_cmd.step);
    const unit_tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });
    const run_tests = b.addRunArtifact(unit_tests);
    const test_step = b.step("test", "Test");
    test_step.dependOn(&run_tests.step);
}
"#;
const PROJ_BUILD_ZON: &str = r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "src" },
}
"#;

fn mcp_make_project(tag: &str, main_content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-mcp-proj-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("build.zig"), PROJ_BUILD_ZIG).unwrap();
    fs::write(dir.join("build.zig.zon"), PROJ_BUILD_ZON).unwrap();
    // Declaração semanticamente única por processo (ver tests/build_test.rs):
    // comentários não mudam a chave de cache; um `pub const` muda o código.
    fs::write(
        dir.join("src/main.zig"),
        format!("{main_content}\npub const _anvil_tag: []const u8 = \"{}-{tag}\";\n", std::process::id()),
    )
    .unwrap();
    dir
}

fn assert_clean(dir: &Path) {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["build.zig", "build.zig.zon", "src"], "projeto sujo: {names:?}");
}

#[test]
fn mcp_build_projeto_devolve_objeto_com_project() {
    if !toolchain_available() {
        return;
    }
    let dir = mcp_make_project("build", "pub fn main() void {}\n");
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": dir.to_str().unwrap(), "timeout_ms": 600000})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert!(payload.is_object(), "payload: {payload}");
    assert_eq!(payload["project"].as_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(payload["diagnostics"], json!([]));
    assert_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_test_projeto_que_falha_vira_diagnostico_absoluto() {
    if !toolchain_available() {
        return;
    }
    let bad = concat!(
        "const std = @import(\"std\");\n",
        "test \"falha\" {\n    try std.testing.expect(1 + 1 == 3);\n}\n",
    );
    let dir = mcp_make_project("testfail", bad);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_test", json!({"file": dir.join("src/main.zig").to_str().unwrap(), "timeout_ms": 600000})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["project"].as_str().unwrap(), dir.to_str().unwrap());
    let diags = payload["diagnostics"].as_array().unwrap();
    let main = dir.join("src/main.zig");
    let d = diags
        .iter()
        .find(|d| d["file"].as_str().unwrap() == main.to_str().unwrap())
        .unwrap_or_else(|| panic!("diagnóstico do main.zig ausente: {payload}"));
    assert!(d["line"].as_u64().unwrap_or(0) >= 1, "linha inválida: {payload}");
    assert_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_single_forca_arquivo_solto_dentro_do_projeto() {
    if !toolchain_available() {
        return;
    }
    let dir = mcp_make_project("single", "pub fn main() void {}\n");
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({
            "file": dir.join("src/main.zig").to_str().unwrap(),
            "single": true, "timeout_ms": 600000
        })),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    // Modo arquivo solto: array simples, sem project.
    assert_eq!(tool_diags(resp), json!([]));
    assert_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_run_projeto_adiciona_project_e_captura_saida() {
    if !toolchain_available() {
        return;
    }
    let dir = mcp_make_project("run", RUN_OK_ZIG);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], false, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["project"].as_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(payload["ran"], "bin/demo");
    assert_eq!(payload["exit_code"], 0);
    assert_eq!(payload["timed_out"], false);
    assert!(payload["stdout"].as_str().unwrap().contains("ola stdout"), "payload: {payload}");
    assert_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_run_projeto_reporta_codigo_de_saida_real() {
    if !toolchain_available() {
        return;
    }
    let dir = mcp_make_project("run3", RUN_EXIT3_ZIG);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["project"].as_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(payload["ran"], "bin/demo");
    assert_eq!(payload["exit_code"], 3, "payload: {payload}");
    assert_eq!(payload["stderr"], "", "stderr não deve vir sujo do zig build: {payload}");
    assert_eq!(payload["timed_out"], false);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_build_timeout_estoura_com_diagnostico_de_tempo_limite() {
    if !toolchain_available() {
        return;
    }
    let dir = mcp_make_project("timeout", "pub fn main() void {}\n");
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": dir.to_str().unwrap(), "timeout_ms": 1})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    let diags = payload["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["message"].as_str().unwrap().contains("tempo limite")),
        "payload: {payload}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_timeout_ms_fora_da_faixa_vira_32602() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": "x.zig", "timeout_ms": 0})),
        call_msg(3, "zig_test", json!({"file": "x.zig", "timeout_ms": 600001})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[1]["error"]["code"], -32602);
    assert_eq!(responses[2]["error"]["code"], -32602);
}

// ---------------------------------------------------------------------------
// zig_members (ZLS) e zig_search com nome qualificado
// ---------------------------------------------------------------------------

fn zls_available() -> bool {
    toolchain_available() && toolchain_home().join("zls-0.17.1/zls").is_file()
}

#[test]
fn zig_members_consulta_init_dir_arraylist_e_filtro_vazio() {
    if !zls_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_members", json!({"type": "std.process.Init"})),
        call_msg(3, "zig_members", json!({"type": "std.Io.Dir", "filter": "openFile"})),
        call_msg(4, "zig_members", json!({"type": "std.ArrayList(u8)"})),
        call_msg(5, "zig_members", json!({"type": "std.process.Init", "filter": "naoExisteAnvil"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 5);

    // std.process.Init: os 6 campos e Minimal.
    let init = &responses[1];
    assert_eq!(init["result"]["isError"], false, "resposta: {init}");
    let text = tool_text(init);
    assert!(text.starts_with("std.process.Init\n"), "{text}");
    assert!(text.contains("campos:\n"), "{text}");
    for campo in ["minimal:", "arena:", "gpa:", "io:", "environ_map:", "preopens:"] {
        assert!(text.contains(&format!("  {campo}")), "falta {campo} em:\n{text}");
    }
    assert!(text.contains("  Minimal: type"), "{text}");

    // std.Io.Dir com filtro "openFile": doc inteira indentada embaixo.
    let dir = &responses[2];
    assert_eq!(dir["result"]["isError"], false, "resposta: {dir}");
    let text = tool_text(dir);
    assert!(text.contains("  fn openFile(dir: Dir"), "{text}");
    assert!(text.contains("    Opens a file"), "{text}");
    assert!(text.contains("    To create a new file"), "{text}");

    // std.ArrayList(u8): items e append (uma vez só).
    let list = &responses[3];
    assert_eq!(list["result"]["isError"], false, "resposta: {list}");
    let text = tool_text(list);
    assert!(text.contains("  items: []u8"), "{text}");
    assert!(text.contains("  fn append("), "{text}");
    assert_eq!(text.lines().filter(|l| l.starts_with("  fn append(")).count(), 1, "{text}");

    // Filtro sem resultado não é erro e informa o total de membros.
    let empty = &responses[4];
    assert_eq!(empty["result"]["isError"], false, "resposta: {empty}");
    let text = tool_text(empty);
    assert!(text.contains("Nenhum membro encontrado com 'naoExisteAnvil'"), "{text}");
    assert!(text.contains("7 membros"), "{text}");
}

#[test]
fn zig_members_tipo_inexistente_e_tipo_sem_std_viram_is_error() {
    if !zls_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_members", json!({"type": "std.process.Initt"})),
        call_msg(3, "zig_members", json!({"type": "std.fs.Dir"})),
        call_msg(4, "zig_members", json!({"type": "process.Init"})),
        call_msg(5, "zig_members", json!({"type": "Init"})),
        call_msg(6, "zig_members", json!({"type": "std.process.Init;"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 6);

    let initt = &responses[1];
    assert_eq!(initt["result"]["isError"], true, "resposta: {initt}");
    let text = tool_text(initt);
    assert!(text.contains("std.process existe, mas não tem 'Initt'"), "{text}");
    assert!(text.contains("Init"), "{text}");

    let fs_dir = &responses[2];
    assert_eq!(fs_dir["result"]["isError"], true, "resposta: {fs_dir}");
    let text = tool_text(fs_dir);
    assert!(text.contains("std.fs existe, mas não tem 'Dir'"), "{text}");
    assert!(text.contains("Ficha de migração (fs-cwd)"), "{text}");

    let sem_std = &responses[3];
    assert_eq!(sem_std["result"]["isError"], true, "resposta: {sem_std}");
    assert!(tool_text(sem_std).contains("std.process.Init"), "resposta: {sem_std}");

    let so_init = &responses[4];
    assert_eq!(so_init["result"]["isError"], true, "resposta: {so_init}");
    assert!(tool_text(so_init).contains("std"), "resposta: {so_init}");

    let com_pv = &responses[5];
    assert_eq!(com_pv["result"]["isError"], true, "resposta: {com_pv}");
}

#[test]
fn zig_search_qualificado_devolve_is_error_com_chamada_zig_members() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_search", json!({"name": "std.Io.Dir.openFile"})),
        call_msg(3, "zig_search", json!({"name": "std.process.Init"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    let r1 = &responses[1];
    assert!(r1.get("error").is_none(), "não deve ser erro de protocolo: {r1}");
    assert_eq!(r1["result"]["isError"], true, "resposta: {r1}");
    let t1 = tool_text(r1);
    assert!(t1.contains("zig_members"), "{t1}");
    assert!(t1.contains("type=\"std.Io.Dir\""), "{t1}");
    assert!(t1.contains("filter=\"openFile\""), "{t1}");

    let r2 = &responses[2];
    assert!(r2.get("error").is_none(), "não deve ser erro de protocolo: {r2}");
    assert_eq!(r2["result"]["isError"], true, "resposta: {r2}");
    let t2 = tool_text(r2);
    assert!(t2.contains("zig_members"), "{t2}");
    assert!(t2.contains("type=\"std.process.Init\""), "{t2}");
}

#[test]
fn zig_scan_mcp_de_ponta_a_ponta_e_members_de_funcao() {
    if !zls_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("anvil-mcp-scan-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("sub")).unwrap();
    let limpo = dir.join("ok.zig");
    fs::write(&limpo, "const std = @import(\"std\");\npub fn main() void { _ = std.Io.Dir.cwd(); }\n").unwrap();
    fs::write(dir.join("sub/antigo.zig"), concat!(
        "const std = @import(\"std\");\n",
        "// std.fs.cwd() @Type\n",
        "const msg = \"@cImport void{}\";\n",
        "const mem = std.mem;\n",
        "fn redef(mem: u8) void { _ = mem.split; }\n",
        "pub fn main() !void {\n",
        "    _ = msg;\n",
        "    _ = std.Thread.Condition;\n",
        "    _ = std.io.getStdIn();\n",
        "    const a = [_]u8{1} ** 3;\n",
        "    _ = a;\n",
        "}\n",
    )).unwrap();

    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_scan", json!({"file": dir.to_str().unwrap()})),
        call_msg(3, "zig_scan", json!({"file": limpo.to_str().unwrap()})),
        call_msg(4, "zig_scan", json!({"file": "/nao-existe-anvil-mcp-scan"})),
        call_msg(5, "zig_scan", json!({})),
        call_msg(6, "zig_members", json!({"type": "std.Io.Dir.openFile"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 6);

    // Pasta com achados: NÃO é isError no MCP.
    let r_dir = &responses[1];
    assert_eq!(r_dir["result"]["isError"], false, "resposta: {r_dir}");
    let text = tool_text(r_dir);
    assert_eq!(text.lines().count(), 1, "JSON deveria ser compacto: {text}");
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["files"], 2);
    assert_eq!(payload["truncated"], false);
    let findings = payload["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3, "payload: {payload}");
    let ids: Vec<&str> = payload["cards"].as_array().unwrap()
        .iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["thread-condition", "stdin-read", "array-mult"]);

    // Arquivo limpo: sem achados, isError false.
    let r_ok = &responses[2];
    assert_eq!(r_ok["result"]["isError"], false, "resposta: {r_ok}");
    let ok_payload: Value = serde_json::from_str(tool_text(r_ok)).unwrap();
    assert_eq!(ok_payload["files"], 1);
    assert_eq!(ok_payload["findings"], json!([]));

    // Arquivo inexistente: isError true.
    let r_missing = &responses[3];
    assert_eq!(r_missing["result"]["isError"], true, "resposta: {r_missing}");
    assert!(tool_text(r_missing).contains("não encontrado"));

    // Parâmetro faltando: erro JSON-RPC -32602.
    assert_eq!(responses[4]["error"]["code"], -32602);

    // members em função comum (Parte C.1): sem dica "(u8)", mostra assinatura.
    let r_fn = &responses[5];
    assert_eq!(r_fn["result"]["isError"], true, "resposta: {r_fn}");
    let t_fn = tool_text(r_fn);
    assert!(t_fn.contains("é uma função"), "{t_fn}");
    assert!(t_fn.contains("fn openFile("), "{t_fn}");
    assert!(!t_fn.contains("(u8)"), "{t_fn}");

    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Item 4: limites de saída, args/stdin, parâmetro desconhecido, projetos sem
// passo run / vários executáveis / fallback zig build run, sinais e cards.
// ---------------------------------------------------------------------------

const RUN_ARGS_STDIN_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "pub fn main(init: std.process.Init) !void {\n",
    "    const out = std.Io.File.stdout();\n",
    "    var it = std.process.Args.Iterator.init(init.minimal.args);\n",
    "    _ = it.next();\n",
    "    while (it.next()) |a| {\n",
    "        try out.writeStreamingAll(init.io, \"[\");\n",
    "        try out.writeStreamingAll(init.io, a);\n",
    "        try out.writeStreamingAll(init.io, \"]\\n\");\n",
    "    }\n",
    "    var buf: [128]u8 = undefined;\n",
    "    while (true) {\n",
    "        const n = std.Io.File.stdin().readStreaming(init.io, &.{&buf}) catch |e| switch (e) {\n",
    "            error.EndOfStream => break,\n",
    "            else => return e,\n",
    "        };\n",
    "        try out.writeStreamingAll(init.io, buf[0..n]);\n",
    "    }\n",
    "}\n",
);

const RUN_SPAM_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "pub fn main(init: std.process.Init) !void {\n",
    "    var buf: [4096]u8 = @splat('a');\n",
    "    buf[4095] = '\\n';\n",
    "    const out = std.Io.File.stdout();\n",
    "    while (true) try out.writeStreamingAll(init.io, &buf);\n",
    "}\n",
);

const RUN_PANIC_ZIG: &str = "pub fn main() void {\n    @panic(\"boom\");\n}\n";

const BUILD_NO_RUN_ZIG: &str = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "semrun",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });
    b.installArtifact(exe);
}
"#;

const BUILD_TWO_BINS_ZIG: &str = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    for ([_][2][]const u8{ .{ "alfa", "src/a.zig" }, .{ "beta", "src/b.zig" } }) |pair| {
        const exe = b.addExecutable(.{
            .name = pair[0],
            .root_module = b.createModule(.{
                .root_source_file = b.path(pair[1]),
                .target = b.graph.host,
                .optimize = .Debug,
            }),
        });
        b.installArtifact(exe);
    }
}
"#;

const BUILD_ONLY_RUN_STEP_ZIG: &str = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "nobin",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });
    const run_cmd = b.addRunArtifact(exe);
    run_cmd.addPassthruArgs();
    b.step("run", "Run").dependOn(&run_cmd.step);
}
"#;

fn make_custom_project(tag: &str, build_zig: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-mcp-item4-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("build.zig"), build_zig).unwrap();
    fs::write(dir.join("build.zig.zon"), PROJ_BUILD_ZON).unwrap();
    for (rel, content) in files {
        fs::write(dir.join(rel), content).unwrap();
    }
    dir
}

#[test]
fn zig_run_args_com_espaco_help_e_stdin_solto_e_projeto_sem_passo_run() {
    if !toolchain_available() {
        return;
    }
    let solo = zig_project("item4-solo", &[("echo.zig", RUN_ARGS_STDIN_ZIG)]);
    let proj = make_custom_project("sem-run", BUILD_NO_RUN_ZIG, &[("src/main.zig", RUN_ARGS_STDIN_ZIG)]);
    let fallback = make_custom_project(
        "fallback-run",
        BUILD_ONLY_RUN_STEP_ZIG,
        &[("src/main.zig", RUN_ARGS_STDIN_ZIG)],
    );

    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({
            "file": solo.join("echo.zig").to_str().unwrap(),
            "args": ["ola mundo", "--help"],
            "stdin": "linha 1\nlinha 2\n"
        })),
        call_msg(3, "zig_run", json!({
            "file": proj.to_str().unwrap(),
            "args": ["ola mundo", "--help"],
            "stdin": "linha 1\nlinha 2\n"
        })),
        call_msg(4, "zig_run", json!({
            "file": fallback.to_str().unwrap(),
            "args": ["um dois", "--help"],
            "stdin": "a\nb\n"
        })),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);

    let r_solo = &responses[1];
    assert_eq!(r_solo["result"]["isError"], false, "resposta: {r_solo}");
    let p_solo = tool_diags(r_solo);
    assert_eq!(p_solo["exit_code"], 0);
    assert_eq!(p_solo["stdout"], "[ola mundo]\n[--help]\nlinha 1\nlinha 2\n");
    assert!(p_solo.get("ran").is_none());
    assert!(p_solo.get("output_limit").is_none());
    assert!(p_solo.get("signal").is_none());

    let r_proj = &responses[2];
    assert_eq!(r_proj["result"]["isError"], false, "resposta: {r_proj}");
    let p_proj = tool_diags(r_proj);
    assert_eq!(p_proj["exit_code"], 0);
    assert_eq!(p_proj["project"], proj.to_str().unwrap());
    assert_eq!(p_proj["ran"], "bin/semrun");
    assert_eq!(p_proj["stdout"], "[ola mundo]\n[--help]\nlinha 1\nlinha 2\n");

    let r_fb = &responses[3];
    assert_eq!(r_fb["result"]["isError"], false, "resposta: {r_fb}");
    let p_fb = tool_diags(r_fb);
    assert_eq!(p_fb["exit_code"], 0);
    assert_eq!(p_fb["project"], fallback.to_str().unwrap());
    assert_eq!(p_fb["ran"], "zig build run");
    assert_eq!(p_fb["stdout"], "[um dois]\n[--help]\na\nb\n");

    let _ = fs::remove_dir_all(&solo);
    let _ = fs::remove_dir_all(&proj);
    let _ = fs::remove_dir_all(&fallback);
}

#[test]
fn zig_run_impressao_sem_fim_bate_output_limit_e_resposta_menor_que_100kb() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("item4-spam", &[("spam.zig", RUN_SPAM_ZIG)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.join("spam.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    let resp = &responses[1];
    let raw = resp.to_string();
    assert!(raw.len() < 100_000, "resposta grande demais: {} bytes", raw.len());
    assert_eq!(resp["result"]["isError"], true, "resposta: {resp}");
    let payload = tool_diags(resp);
    assert_eq!(payload["output_limit"], true, "payload: {payload}");
    assert_eq!(payload["timed_out"], false);
    assert_eq!(payload["exit_code"], Value::Null);
    assert!(payload.get("signal").is_none());
    let stdout = payload["stdout"].as_str().unwrap();
    assert!(stdout.contains("[... ") && stdout.contains(" bytes omitidos ...]"), "stdout len={}", stdout.len());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_run_projeto_com_dois_executaveis_com_e_sem_bin() {
    if !toolchain_available() {
        return;
    }
    let a = "const std = @import(\"std\");\npub fn main(init: std.process.Init) !void { try std.Io.File.stdout().writeStreamingAll(init.io, \"sou-alfa\\n\"); }\n";
    let b = "const std = @import(\"std\");\npub fn main(init: std.process.Init) !void { try std.Io.File.stdout().writeStreamingAll(init.io, \"sou-beta\\n\"); }\n";
    let dir = make_custom_project("dois-bins", BUILD_TWO_BINS_ZIG, &[("src/a.zig", a), ("src/b.zig", b)]);

    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.to_str().unwrap()})),
        call_msg(3, "zig_run", json!({"file": dir.to_str().unwrap(), "bin": "naoexiste"})),
        call_msg(4, "zig_run", json!({"file": dir.to_str().unwrap(), "bin": "beta"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);

    let sem_bin = &responses[1];
    assert_eq!(sem_bin["result"]["isError"], true, "resposta: {sem_bin}");
    let t = tool_text(sem_bin);
    assert!(t.contains("alfa") && t.contains("beta"), "{t}");

    let bin_invalido = &responses[2];
    assert_eq!(bin_invalido["result"]["isError"], true, "resposta: {bin_invalido}");
    let t = tool_text(bin_invalido);
    assert!(t.contains("naoexiste") && t.contains("alfa") && t.contains("beta"), "{t}");

    let com_bin = &responses[3];
    assert_eq!(com_bin["result"]["isError"], false, "resposta: {com_bin}");
    let payload = tool_diags(com_bin);
    assert_eq!(payload["exit_code"], 0);
    assert_eq!(payload["ran"], "bin/beta");
    assert_eq!(payload["stdout"], "sou-beta\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zig_run_panico_reporta_sigabrt_e_falha_compilacao_traz_cards() {
    if !toolchain_available() {
        return;
    }
    let old_fs = concat!(
        "const std = @import(\"std\");\n",
        "pub fn main() !void {\n",
        "    const f = try std.fs.cwd().createFile(\"x\", .{});\n",
        "    defer f.close();\n",
        "}\n",
    );
    let dir = zig_project("item4-sig-card", &[("panic.zig", RUN_PANIC_ZIG), ("old.zig", old_fs)]);
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": dir.join("panic.zig").to_str().unwrap()})),
        call_msg(3, "zig_run", json!({"file": dir.join("old.zig").to_str().unwrap()})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    let r_panic = &responses[1];
    assert_eq!(r_panic["result"]["isError"], true, "resposta: {r_panic}");
    let p_panic = tool_diags(r_panic);
    assert_eq!(p_panic["exit_code"], Value::Null);
    assert_eq!(p_panic["signal"], "SIGABRT", "payload: {p_panic}");
    assert_eq!(p_panic["timed_out"], false);

    let r_old = &responses[2];
    assert_eq!(r_old["result"]["isError"], true, "resposta: {r_old}");
    let p_old = tool_diags(r_old);
    assert_eq!(p_old["exit_code"], Value::Null);
    assert_eq!(p_old["stderr"], "", "stderr deve ser vazio quando entendido: {p_old}");
    let cards = p_old["cards"].as_array().expect("esperava cards na falha de compilação do zig_run");
    assert!(cards.iter().any(|c| c["id"] == "fs-cwd"), "cards: {cards:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_parametro_desconhecido_em_duas_ferramentas_vira_32602() {
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_run", json!({"file": "a.zig", "flag_errada": true})),
        call_msg(3, "zig_build", json!({"file": "a.zig", "args": ["x"]})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    assert_eq!(responses[1]["error"]["code"], -32602);
    let m1 = responses[1]["error"]["message"].as_str().unwrap();
    assert!(m1.contains("flag_errada") && m1.contains("args") && m1.contains("stdin"), "{m1}");

    assert_eq!(responses[2]["error"]["code"], -32602);
    let m2 = responses[2]["error"]["message"].as_str().unwrap();
    assert!(m2.contains("args") && m2.contains("file") && m2.contains("timeout_ms"), "{m2}");
}

// ---------------------------------------------------------------------------
// Item 5: tetos de resposta, langref/notes unificados, members compacto,
// JSON compacto no MCP, hover base 1 (diagnóstico + acento + sem símbolo) e
// ficha heap-page-size no scan/build.
// ---------------------------------------------------------------------------

/// Apaga a pasta temporária automaticamente ao sair do escopo, mesmo em falha.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn item5_langref_e_notes_tetos_subsecao_splat_e_notes_io() {
    if !toolchain_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_langref", json!({"term": "@splat"})),
        call_msg(3, "zig_langref", json!({"term": "comptime"})),
        call_msg(4, "zig_langref", json!({"term": "switch"})),
        call_msg(5, "zig_notes", json!({"term": "Io"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 5);

    // @splat acha a subseção @splat com o texto só dela, bem abaixo de 9000 chars.
    let splat = tool_text(&responses[1]);
    assert_eq!(responses[1]["result"]["isError"], false);
    assert!(splat.starts_with("== @splat (#splat) =="), "início:\n{}", &splat[..200.min(splat.len())]);
    assert!(splat.contains("@splat(element: anytype)"), "{splat}");
    assert!(splat.chars().count() <= 9_000, "len={}", splat.chars().count());

    // comptime e switch cabem no teto de 9000 e trazem a linha final de outras seções.
    for (resp, expected_hdr) in [
        (&responses[2], "== comptime (#comptime) =="),
        (&responses[3], "== switch (#switch) =="),
    ] {
        assert_eq!(resp["result"]["isError"], false);
        let text = tool_text(resp);
        assert!(text.starts_with(expected_hdr), "início: {}", text.lines().next().unwrap_or(""));
        assert!(text.chars().count() <= 9_000, "len={}", text.chars().count());
        let last = text.lines().last().unwrap_or("");
        assert!(last.starts_with("Outras seções"), "última linha: {last}");
    }

    // notes Io começa pela 0.17.0 ou 0.16.0, não traz "Version" e respeita 9000 chars.
    let notes_io = tool_text(&responses[4]);
    assert_eq!(responses[4]["result"]["isError"], false);
    assert!(
        notes_io.starts_with("== Zig 0.17.0:") || notes_io.starts_with("== Zig 0.16.0:"),
        "início: {}",
        notes_io.lines().next().unwrap_or("")
    );
    assert!(!notes_io.contains("Version"), "não deveria trazer Version:\n{notes_io}");
    assert!(notes_io.chars().count() <= 9_000, "len={}", notes_io.chars().count());
    let last = notes_io.lines().last().unwrap_or("");
    assert!(last.starts_with("Outras seções"), "última linha: {last}");
}

#[test]
fn item5_members_tetos_dir_linux_c_e_filtro_assinatura_inteira() {
    if !zls_available() {
        return;
    }
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_members", json!({"type": "std.Io.Dir"})),
        call_msg(3, "zig_members", json!({"type": "std.Io.Dir", "filter": "CopyFileError"})),
        call_msg(4, "zig_members", json!({"type": "std.os.linux"})),
        call_msg(5, "zig_members", json!({"type": "std.c"})),
        call_msg(6, "zig_members", json!({"type": "std.mem"})),
        call_msg(7, "zig_members", json!({"type": "std.Io"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 7);

    // std.Io.Dir: <= 12000 chars, cada linha <= 200 chars.
    let dir_txt = tool_text(&responses[1]);
    assert_eq!(responses[1]["result"]["isError"], false);
    assert!(dir_txt.chars().count() <= 12_000, "std.Io.Dir len={}", dir_txt.chars().count());
    for line in dir_txt.lines() {
        assert!(line.chars().count() <= 200, "linha > 200 ({}): {line}", line.chars().count());
    }
    assert!(dir_txt.contains("..."), "esperava assinatura longa cortada em std.Io.Dir");

    // Com filtro <= 5 (CopyFileError): assinatura vem inteira (> 200 chars, sem corte).
    let filtered = tool_text(&responses[2]);
    assert_eq!(responses[2]["result"]["isError"], false);
    let err_line = filtered
        .lines()
        .find(|l| l.contains("CopyFileError:"))
        .unwrap_or_else(|| panic!("falta CopyFileError em:\n{filtered}"));
    assert!(err_line.chars().count() > 200, "assinatura filtrada deveria vir inteira: {err_line}");
    assert!(err_line.ends_with('}'), "assinatura filtrada cortada: {err_line}");

    // std.mem e std.Io: grandes, mas mantêm a assinatura das funções de uso comum.
    for (resp, nome, assinatura) in [
        (&responses[5], "std.mem", "  fn splitScalar(comptime T: type, buffer: []const T, delimiter: T)"),
        (&responses[6], "std.Io", "  fn sleep(io: Io, duration: Duration, clock: Clock)"),
    ] {
        assert_eq!(resp["result"]["isError"], false, "{nome}: {resp}");
        let text = tool_text(resp);
        assert!(text.chars().count() <= 12_000, "{nome} len={}", text.chars().count());
        assert!(text.contains(assinatura), "{nome} sem assinaturas:\n{text}");
        assert!(text.lines().all(|l| l.chars().count() <= 200), "{nome} com linha > 200:\n{text}");
    }

    // std.os.linux e std.c: caem para só nomes por seção, <= 12000, linhas <= 200, avisando filter.
    for (resp, nome) in [(&responses[3], "std.os.linux"), (&responses[4], "std.c")] {
        assert_eq!(resp["result"]["isError"], false, "{nome}: {resp}");
        let text = tool_text(resp);
        assert!(text.chars().count() <= 12_000, "{nome} len={}", text.chars().count());
        assert!(text.contains("filter"), "{nome} sem dica de filter:\n{text}");
        for line in text.lines() {
            assert!(
                line.chars().count() <= 200,
                "{nome} linha > 200 ({}): {line}",
                line.chars().count()
            );
        }
    }
}

#[test]
fn item5_json_compacto_nas_respostas_mcp() {
    if !toolchain_available() {
        return;
    }
    let dir = TempDir(zig_project(
        "item5-compact",
        &[("ok.zig", OK_ZIG), ("bad.zig", BAD_ZIG)],
    ));
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_build", json!({"file": dir.0.join("bad.zig").to_str().unwrap()})),
        call_msg(3, "zig_fmt", json!({"file": dir.0.join("ok.zig").to_str().unwrap()})),
        call_msg(4, "zig_run", json!({"file": dir.0.join("ok.zig").to_str().unwrap()})),
        call_msg(5, "zig_search", json!({"name": "ArrayList"})),
        call_msg(6, "zig_cards", json!({"term": "heap-page-size"})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 6);
    for (i, resp) in responses[1..].iter().enumerate() {
        let text = tool_text(resp);
        assert_eq!(
            text.lines().count(),
            1,
            "resposta {} não está em JSON compacto:\n{}",
            i + 2,
            &text[..300.min(text.len())]
        );
        let _: Value = serde_json::from_str(text).expect("deveria ser JSON válido");
    }
}

#[test]
fn item5_hover_com_posicao_do_diagnostico_linha_com_acento_e_sem_simbolo() {
    if !zls_available() {
        return;
    }
    let src = concat!(
        "/// Calcula o dobro do valor.\n",
        "fn dobro(x: u32) u32 {\n",
        "    return x * 2;\n",
        "}\n",
        "pub fn main() void {\n",
        "    const acento = \"ação café\"; const ok = dobro(21);\n",
        "    _ = acento;\n",
        "    _ = ok;\n",
        "    const errado: bool = dobro(10);\n",
        "    _ = errado;\n",
        "}\n",
    );
    let dir = TempDir(zig_project("item5-hover", &[("demo.zig", src)]));
    let file = dir.0.join("demo.zig");
    let file_str = file.to_str().unwrap();

    // 1) Pega a posição exata de um diagnóstico real do zig_build.
    let build_resps = mcp_session(
        &[initialize_msg(), call_msg(2, "zig_build", json!({"file": file_str}))],
        &toolchain_home(),
    );
    let diags = tool_diags(&build_resps[1]);
    let diag = diags
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["line"].as_u64() == Some(9))
        .unwrap_or_else(|| panic!("diagnóstico na linha 9 ausente: {diags}"));
    let diag_line = diag["line"].as_u64().unwrap();
    let diag_col = diag["column"].as_u64().unwrap();

    // 2) Coluna em bytes (base 1, como o Zig conta) de `dobro` na linha 6, depois de "ação café".
    let line6 = src.lines().nth(5).unwrap();
    let byte_pos = line6.find("dobro").unwrap();
    let byte_col = byte_pos as u64 + 1;
    // Garante que bytes e caracteres realmente diferem nessa linha (há acentos antes).
    assert!(byte_pos > line6[..byte_pos].chars().count());

    let messages = vec![
        initialize_msg(),
        // Hover usando a posição copiada direto do diagnóstico.
        call_msg(2, "zig_hover", json!({"file": file_str, "line": diag_line, "column": diag_col})),
        // Hover numa linha com acentos antes do símbolo.
        call_msg(3, "zig_hover", json!({"file": file_str, "line": 6, "column": byte_col})),
        // Hover em posição sem símbolo (espaços no início da linha 6).
        call_msg(4, "zig_hover", json!({"file": file_str, "line": 6, "column": 1})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 4);

    let from_diag = tool_text(&responses[1]);
    assert_eq!(responses[1]["result"]["isError"], false);
    assert!(from_diag.contains("fn dobro(x: u32) u32"), "hover do diagnóstico ({diag_line}:{diag_col}):\n{from_diag}");
    assert!(from_diag.contains("Calcula o dobro"), "{from_diag}");

    let with_accent = tool_text(&responses[2]);
    assert_eq!(responses[2]["result"]["isError"], false);
    assert!(with_accent.contains("fn dobro(x: u32) u32"), "hover com acento (6:{byte_col}):\n{with_accent}");
    assert!(with_accent.contains("Calcula o dobro"), "{with_accent}");

    let no_sym = tool_text(&responses[3]);
    assert_eq!(responses[3]["result"]["isError"], false);
    assert!(no_sym.contains("const acento = \"ação café\";"), "deveria mostrar a linha de código:\n{no_sym}");
}

#[test]
fn item5_scan_e_build_acham_std_mem_page_size_com_ficha_heap_page_size() {
    if !zls_available() {
        return;
    }
    let src = concat!(
        "const std = @import(\"std\");\n",
        "pub fn main() void {\n",
        "    const p = std.mem.page_size;\n",
        "    _ = p;\n",
        "}\n",
    );
    let dir = TempDir(zig_project("item5-pagesize", &[("ps.zig", src)]));
    let file_str = dir.0.join("ps.zig").to_str().unwrap().to_string();
    let messages = vec![
        initialize_msg(),
        call_msg(2, "zig_scan", json!({"file": file_str})),
        call_msg(3, "zig_build", json!({"file": file_str})),
    ];
    let responses = mcp_session(&messages, &toolchain_home());
    assert_eq!(responses.len(), 3);

    // zig_scan encontra std.mem.page_size com ficha heap-page-size.
    assert_eq!(responses[1]["result"]["isError"], false);
    let scan_payload = tool_diags(&responses[1]);
    let findings = scan_payload["findings"].as_array().unwrap();
    let f = findings
        .iter()
        .find(|f| f["name"] == "std.mem.page_size")
        .unwrap_or_else(|| panic!("std.mem.page_size ausente: {scan_payload}"));
    assert_eq!(f["card"], "heap-page-size");
    let cards = scan_payload["cards"].as_array().unwrap();
    let card = cards.iter().find(|c| c["id"] == "heap-page-size").unwrap();
    assert!(card["after"].as_str().unwrap().contains("std.heap.pageSize()"));
    assert!(card["after"].as_str().unwrap().contains("std.heap.page_size_min"));

    // zig_build também anexa a ficha heap-page-size.
    assert_eq!(responses[2]["result"]["isError"], true);
    let build_payload = tool_diags(&responses[2]);
    let build_cards = build_payload["cards"].as_array().unwrap();
    assert!(build_cards.iter().any(|c| c["id"] == "heap-page-size"), "{build_payload}");
}
// ---------------------------------------------------------------------------
// Robustez do protocolo
// ---------------------------------------------------------------------------

/// Envia bytes crus e devolve as linhas de resposta já como JSON.
fn mcp_raw(input: &[u8]) -> Vec<Value> {
    let mut child = Command::new(BIN)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn linha_que_nao_e_utf8_vira_erro_e_o_servidor_continua() {
    let resps = mcp_raw(b"{\"x\":\"\xff\"}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"ping\"}\n");
    assert_eq!(resps.len(), 2, "{resps:?}");
    assert_eq!(resps[0]["error"]["code"], -32700);
    assert_eq!(resps[1]["id"], 5);
    assert!(resps[1]["result"].is_object());
}

#[test]
fn lote_responde_em_uma_lista_so_com_os_pedidos() {
    let resps = mcp_raw(
        concat!(
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":2,"method":"nada"}]"#,
            "\n",
            r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#,
            "\n[]\n"
        )
        .as_bytes(),
    );
    assert_eq!(resps.len(), 2, "{resps:?}");
    // Cada linha é atendida em paralelo: as respostas podem trocar de ordem.
    let lote = resps.iter().find_map(Value::as_array).unwrap();
    let vazia = resps.iter().find(|r| r.is_object()).unwrap();
    assert_eq!(lote.len(), 2);
    assert_eq!(lote[0]["id"], 1);
    assert_eq!(lote[1]["error"]["code"], -32601);
    assert_eq!(vazia["error"]["code"], -32600, "lista vazia é inválida");
}

#[test]
fn versao_de_protocolo_desconhecida_recebe_uma_suportada() {
    let pedir = |v: &str| {
        let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": v}});
        mcp_raw(format!("{msg}\n").as_bytes())[0]["result"]["protocolVersion"].clone()
    };
    assert_eq!(pedir("2025-06-18"), "2025-06-18");
    assert_eq!(pedir("1999-01-01"), "2025-11-25");
}

#[test]
fn zig_search_acha_extern_c_e_aceita_builtin_extinto() {
    if !toolchain_available() {
        return;
    }
    let resps = mcp_session(
        &[
            call_msg(1, "zig_search", json!({"name": "pthread_create"})),
            call_msg(2, "zig_search", json!({"name": "@Type"})),
        ],
        &toolchain_home(),
    );
    let texto = |i: usize| -> Value {
        serde_json::from_str(resps[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert!(
        texto(0)["matches"][0]["signature"].as_str().unwrap().contains("extern \"c\" fn pthread_create"),
        "{}", texto(0)
    );
    assert_eq!(texto(1)["cards"][0]["id"], "type-reify");
}

#[test]
fn erros_sem_localizacao_trazem_o_motivo() {
    if !toolchain_available() {
        return;
    }
    let solto = zig_project(
        "sem-loc-link",
        &[("l.zig", "extern fn naoexiste() void;\npub fn main() void { naoexiste(); }\n")],
    );
    let panico = zig_project(
        "sem-loc-panico",
        &[("build.zig", "const std = @import(\"std\");\npub fn build(b: *std.Build) void {\n    _ = b.dependency(\"foo\", .{});\n}\n")],
    );
    let passo = zig_project(
        "sem-loc-passo",
        &[("build.zig", "const std = @import(\"std\");\npub fn build(b: *std.Build) void {\n    _ = b;\n}\n")],
    );
    let resps = mcp_session(
        &[
            call_msg(1, "zig_build", json!({"file": solto.join("l.zig")})),
            call_msg(2, "zig_build", json!({"file": panico})),
            call_msg(3, "zig_test", json!({"file": passo})),
        ],
        &toolchain_home(),
    );
    let texto = |i: usize| -> Value {
        serde_json::from_str(resps[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let link = texto(0);
    assert_eq!(link[0]["message"], "undefined symbol: naoexiste", "{link}");
    assert!(link[0]["detail"].as_str().unwrap().contains("referenced by"), "{link}");
    let p = texto(1);
    assert_eq!(p["diagnostics"][0]["message"], "pânico: no dependency named foo", "{p}");
    assert_eq!(p["diagnostics"][0]["line"], 3, "{p}");
    let s = texto(2);
    assert_eq!(s["diagnostics"][0]["message"], "no such step: test", "{s}");
    for d in [solto, panico, passo] {
        let _ = fs::remove_dir_all(&d);
    }
}

//! Testes de integração de `anvil-zig build` e `anvil-zig test` com a
//! toolchain real: compilam um .zig certo e um errado e conferem o JSON.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_anvil-zig");

fn toolchain_home() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("toolchain")
}

fn toolchain_available() -> bool {
    toolchain_home().join("zig-0.17.1/zig").is_file()
}

/// Diretório temporário único com um arquivo .zig de conteúdo dado.
fn zig_project(tag: &str, name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-zig-src-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), content).unwrap();
    dir
}

fn run_bin(args: &[&str], home: &Path) -> Output {
    Command::new(BIN)
        .args(args)
        .env("ANVIL_ZIG_HOME", home)
        .output()
        .unwrap()
}

fn stdout_json(out: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("stdout não é JSON: {e}\n{stdout}"))
}

const GOOD_MAIN: &str = "pub fn main() void {}\n";
const BAD_MAIN: &str = "pub fn main() void {\n    const x: u8 = 300;\n    _ = x;\n}\n";
const GOOD_TEST: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"ok\" {\n    try std.testing.expect(1 + 1 == 2);\n}\n",
);
const BAD_TEST: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"falha\" {\n    try std.testing.expect(1 + 1 == 3);\n}\n",
);
// Em modo test, `main` não é analisado; um bloco comptime força a análise.
const BAD_COMPILE_FOR_TEST: &str = "comptime {\n    const x: u8 = 300;\n    _ = x;\n}\n";

#[test]
fn build_arquivo_certo_sai_zero_com_json_vazio() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("build-ok", "ok.zig", GOOD_MAIN);
    let file = dir.join("ok.zig");
    let out = run_bin(&["build", file.to_str().unwrap()], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout_json(&out), serde_json::json!([]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Compilação concluída."), "stderr: {stderr}");
    // Nenhum artefato deixado ao lado do código-fonte.
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_arquivo_errado_emite_diagnostico_json() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("build-err", "bad.zig", BAD_MAIN);
    let file = dir.join("bad.zig");
    let out = run_bin(&["build", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    assert!(!diags.is_empty());
    let d = diags
        .iter()
        .find(|d| d["message"].as_str().unwrap().contains("cannot represent"))
        .unwrap_or_else(|| panic!("diagnóstico esperado ausente: {json}"));
    assert_eq!(d["file"].as_str().unwrap(), file.to_str().unwrap());
    assert_eq!(d["line"].as_u64(), Some(2));
    assert!(d["column"].as_u64().unwrap() >= 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_arquivo_certo_sai_zero_com_json_vazio() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("test-ok", "ok.zig", GOOD_TEST);
    let file = dir.join("ok.zig");
    let out = run_bin(&["test", file.to_str().unwrap()], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout_json(&out), serde_json::json!([]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Todos os testes passaram."), "stderr: {stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_arquivo_errado_emite_diagnostico_json() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("test-err", "badtest.zig", BAD_TEST);
    let file = dir.join("badtest.zig");
    let out = run_bin(&["test", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    assert_eq!(diags.len(), 1, "json: {json}");
    let d = &diags[0];
    assert_eq!(d["file"].as_str().unwrap(), file.to_str().unwrap());
    assert_eq!(d["line"].as_u64(), Some(3));
    assert!(d["message"].as_str().unwrap().contains("TestUnexpectedResult"), "json: {json}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_erro_de_compilacao_tambem_vira_json() {
    if !toolchain_available() {
        return;
    }
    let dir = zig_project("test-compile-err", "bad.zig", BAD_COMPILE_FOR_TEST);
    let file = dir.join("bad.zig");
    let out = run_bin(&["test", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    assert!(diags.iter().any(|d| d["message"].as_str().unwrap().contains("cannot represent")));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn arquivo_inexistente_sai_com_2() {
    let home = toolchain_home();
    let out = run_bin(&["build", "/tmp/nao-existe-anvil-zig/x.zig"], &home);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Arquivo não encontrado"), "stderr: {stderr}");
}

#[test]
fn sem_toolchain_build_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-build-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_bin(&["build", "x.zig"], &home);
    assert_eq!(out.status.code(), Some(37));
}

#[test]
fn sem_argumento_de_arquivo_sai_com_2() {
    let home = toolchain_home();
    let out = run_bin(&["test"], &home);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig test"), "stderr: {stderr}");
}

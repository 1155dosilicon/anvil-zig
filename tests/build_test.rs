//! Testes de integração de `anvil-zig build` e `anvil-zig test` com a
//! toolchain real: compilam um .zig certo e um errado e conferem o JSON.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_anvil-zig");

mod comum;
use comum::toolchain_home;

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
        .env("ANVIL_ZIG_CACHE_DIR", test_cache_dir())
        .output()
        .unwrap()
}

/// Cache de teste em pasta temporária fixa (nunca o cache real do usuário),
/// compartilhado entre os binários de teste para aproveitar o cache quente.
fn test_cache_dir() -> PathBuf {
    std::env::temp_dir().join("anvil-zig-test-xdg").join("anvil-zig")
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

/// Sem a toolchain, os testes que dependem dela passam sem testar nada. Este
/// falha no lugar deles, para isso não parecer sucesso.
#[test]
fn toolchain_dos_testes_esta_instalada() {
    if std::env::var_os("ANVIL_ZIG_TESTES_SEM_TOOLCHAIN").is_some() {
        return;
    }
    assert!(
        toolchain_available() && toolchain_home().join("zls-0.17.1/zls").is_file(),
        "faltam zig-0.17.1 e zls-0.17.1 em {}: defina ANVIL_ZIG_HOME ou crie a pasta toolchain/. \
         Para rodar só os testes que não precisam deles, defina ANVIL_ZIG_TESTES_SEM_TOOLCHAIN=1.",
        toolchain_home().display()
    );
}

#[test]
fn arquivo_inexistente_sai_com_2() {
    if !toolchain_available() {
        return;
    }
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
    assert!(stderr.contains("Uso: anvil-zig"), "stderr: {stderr}");
    assert!(stderr.contains("test <arquivo.zig|pasta|build.zig>"), "stderr: {stderr}");
}

// ---------------------------------------------------------------------------
// Modo projeto (build.zig), timeout e cache persistente.
// ---------------------------------------------------------------------------

const BUILD_ZIG: &str = r#"const std = @import("std");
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
const BUILD_ZON: &str = r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "src" },
}
"#;

const PROJ_MAIN_OK: &str = "pub fn main() void {}\npub const _anvil_tag: []const u8 = \"__ANVIL_TAG__\";\n";
const PROJ_MAIN_GOODTEST: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"ok-__ANVIL_TAG__\" {\n    try std.testing.expect(1 + 1 == 2);\n}\n",
);
const PROJ_MAIN_BADTEST: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"falha-__ANVIL_TAG__\" {\n    try std.testing.expect(1 + 1 == 3);\n}\n",
);

/// Cria um projeto Zig completo (build.zig, build.zig.zon, src/main.zig).
fn make_project(tag: &str, main_content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-proj-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("build.zig"), BUILD_ZIG).unwrap();
    fs::write(dir.join("build.zig.zon"), BUILD_ZON).unwrap();
    // Unicidade semântica por execução: o cache global é compartilhado e o
    // Zig reusa o binário de teste de código idêntico, cujo debug apontaria
    // para o projeto antigo. O nome do teste (e um `pub const`) com pid+tag
    // muda o código de verdade — comentários não mudam a chave de cache.
    let content = main_content.replace("__ANVIL_TAG__", &format!("{}-{tag}", std::process::id()));
    fs::write(dir.join("src/main.zig"), content).unwrap();
    dir
}

/// Confere que a pasta do projeto não ganhou artefatos (.zig-cache, zig-out).
fn assert_project_clean(dir: &Path) {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["build.zig", "build.zig.zon", "src"], "projeto sujo: {names:?}");
}

#[test]
fn build_projeto_pasta_devolve_objeto_com_project_e_nada_suja() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("a-build", PROJ_MAIN_OK);
    let out = run_bin(&["build", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let json = stdout_json(&out);
    assert!(json.is_object(), "esperava objeto: {json}");
    assert_eq!(json["project"].as_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(json["diagnostics"], serde_json::json!([]));
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn morte_por_sigkill_nao_deixa_orfaos_nem_pasta_temporaria() {
    if !toolchain_available() {
        return;
    }
    use std::process::Stdio;
    let pid = std::process::id();
    let file = std::env::temp_dir().join(format!("anvil-kill-{pid}.zig"));
    fs::write(
        &file,
        "const std = @import(\"std\");\ntest \"trava\" {\n    while (true) {}\n}\n",
    )
    .unwrap();
    let mut child = Command::new(BIN)
        .args(["test", file.to_str().unwrap(), "--timeout-ms", "60000"])
        .env("ANVIL_ZIG_HOME", toolchain_home())
        .env("ANVIL_ZIG_CACHE_DIR", test_cache_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let apid = child.id();
    let prefix = format!("anvil-zig-run-{apid}-");
    // Espera a pasta temporária do filho aparecer (zig já spawned).
    let mut seen = false;
    for _ in 0..200 {
        if std::env::temp_dir()
            .read_dir()
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        {
            seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(seen, "pasta temporária do filho não apareceu");
    // Espera o processo zig de fato rodar (vigia já spawned) antes de matar,
    // para não atingir a janela entre criar a pasta e spawnar o vigia.
    let needle = file.to_str().unwrap();
    let mut running = false;
    for _ in 0..300 {
        let ps = Command::new("ps").args(["-eo", "cmd"]).output().unwrap();
        if String::from_utf8_lossy(&ps.stdout).contains(needle) {
            running = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(running, "processo zig não chegou a rodar");
    std::thread::sleep(std::time::Duration::from_millis(500));
    // SIGKILL não pode ser capturado: o vigia destacado é quem limpa.
    child.kill().unwrap();
    let _ = child.wait();
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let leftover: Vec<String> = std::env::temp_dir()
        .read_dir()
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    assert!(leftover.is_empty(), "pastas temporárias órfãs: {leftover:?}");
    // Nenhum processo zig nem binário compilado deste alvo pode sobreviver.
    let ps = Command::new("ps").args(["-eo", "pid,cmd"]).output().unwrap();
    let text = String::from_utf8_lossy(&ps.stdout);
    let orphans: Vec<&str> = text
        .lines()
        .filter(|l| (l.contains(needle) || l.contains(&prefix)) && !l.contains("ps -eo"))
        .collect();
    assert!(orphans.is_empty(), "processos órfãos: {orphans:?}");
    let _ = fs::remove_file(&file);
}

#[test]
fn build_projeto_via_build_zig_e_via_arquivo_sobe_ate_a_pasta() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("a-paths", PROJ_MAIN_OK);
    for arg in [dir.join("build.zig"), dir.join("src/main.zig")] {
        let out = run_bin(&["build", arg.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let json = stdout_json(&out);
        assert_eq!(json["project"].as_str().unwrap(), dir.to_str().unwrap(), "arg={arg:?}");
    }
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_projeto_que_passa_devolve_objeto_com_diagnostics_vazio() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("a-testok", PROJ_MAIN_GOODTEST);
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let json = stdout_json(&out);
    assert_eq!(json["project"].as_str().unwrap(), dir.to_str().unwrap());
    assert_eq!(json["diagnostics"], serde_json::json!([]));
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_projeto_que_falha_vira_diagnostico_com_caminho_absoluto() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("a-testfail", PROJ_MAIN_BADTEST);
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    assert_eq!(json["project"].as_str().unwrap(), dir.to_str().unwrap());
    let diags = json["diagnostics"].as_array().expect("diagnostics array");
    assert!(!diags.is_empty(), "json: {json}");
    let main = dir.join("src/main.zig");
    let d = diags
        .iter()
        .find(|d| d["file"].as_str().unwrap() == main.to_str().unwrap())
        .unwrap_or_else(|| panic!("diagnóstico do main.zig ausente: {json}\nSTDERR:\n{}", String::from_utf8_lossy(&out.stderr)));
    assert!(d["line"].as_u64().unwrap_or(0) >= 1, "linha inválida: {json}");
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn single_forca_arquivo_solto_dentro_do_projeto() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("a-single", PROJ_MAIN_OK);
    let file = dir.join("src/main.zig");
    let out = run_bin(&["build", file.to_str().unwrap(), "--single", "--timeout-ms", "600000"], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    // Modo arquivo solto: array simples, sem campo project.
    assert_eq!(stdout_json(&out), serde_json::json!([]));
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_timeout_estoura_mata_arvore_e_emite_diagnostico() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("b-buildto", PROJ_MAIN_OK);
    let out = run_bin(&["build", dir.to_str().unwrap(), "--timeout-ms", "1"], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json["diagnostics"].as_array().expect("diagnostics array");
    assert!(
        diags.iter().any(|d| d["message"].as_str().unwrap().contains("tempo limite")),
        "json: {json}"
    );
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_timeout_estoura_emite_diagnostico_de_tempo_limite() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("b-testto", PROJ_MAIN_GOODTEST);
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "1"], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json["diagnostics"].as_array().expect("diagnostics array");
    assert!(
        diags.iter().any(|d| d["message"].as_str().unwrap().contains("tempo limite")),
        "json: {json}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn timeout_fora_da_faixa_sai_com_2() {
    let home = toolchain_home();
    for bad in ["0", "600001", "abc"] {
        let out = run_bin(&["build", "x.zig", "--timeout-ms", bad], &home);
        assert_eq!(out.status.code(), Some(2), "timeout-ms={bad}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--timeout-ms"), "stderr: {stderr}");
    }
}

#[test]
fn cache_persistente_e_criado_fora_do_projeto() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("c-cache", PROJ_MAIN_OK);
    let out = run_bin(&["build", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    // Cache local e global criados na pasta de teste, nunca no projeto.
    assert!(test_cache_dir().join("local").is_dir());
    assert!(test_cache_dir().join("global").is_dir());
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_bem_sucedido_grava_marcador_de_cache_pronto_do_modo() {
    if !toolchain_available() {
        return;
    }
    // Cache de teste já aquecido: o build é rápido (não espera compilação a
    // frio). Após o sucesso, o marcador do modo projeto/versão existe no
    // cache global; a próxima compilação usará o limite padrão menor.
    let dir = make_project("c-marker", PROJ_MAIN_OK);
    let out = run_bin(&["build", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let marker = test_cache_dir().join("global/markers/0.17.1-project.ready");
    assert!(marker.is_file(), "marcador de projeto não gravado após sucesso: {}", marker.display());
    let _ = fs::remove_dir_all(&dir);
}

const MULTI_FAIL_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"igual-__ANVIL_TAG__\" {\n",
    "    try std.testing.expectEqual(@as(u32, 3), @as(u32, 2));\n",
    "}\n",
    "test \"vaza-__ANVIL_TAG__\" {\n",
    "    _ = try std.testing.allocator.alloc(u8, 10);\n",
    "}\n",
    "test \"panico-__ANVIL_TAG__\" {\n",
    "    var i: usize = 5;\n",
    "    _ = &i;\n",
    "    const a = [_]u8{ 1, 2 };\n",
    "    std.debug.print(\"{d}\\n\", .{a[i]});\n",
    "}\n",
);

#[test]
fn test_solto_devolve_expect_equal_vazamento_e_panico() {
    if !toolchain_available() {
        return;
    }
    let content = MULTI_FAIL_ZIG.replace("__ANVIL_TAG__", &format!("{}-solto", std::process::id()));
    let dir = zig_project("test-multi-solto", "multi.zig", &content);
    let file = dir.join("multi.zig");
    let out = run_bin(&["test", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    assert_eq!(
        diags.len(),
        3,
        "esperava 3 diagnósticos: {json}\nSTDERR:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(diags[0]["file"].as_str(), file.to_str());
    assert_eq!(diags[0]["line"].as_u64(), Some(3));
    assert!(
        diags[0]["message"].as_str().unwrap().contains("falhou: TestExpectedEqual"),
        "d0: {}",
        diags[0]
    );
    assert_eq!(diags[0]["detail"].as_str(), Some("expected 3, found 2"));

    assert_eq!(diags[1]["file"].as_str(), file.to_str());
    assert_eq!(diags[1]["line"].as_u64(), Some(6));
    assert!(
        diags[1]["message"].as_str().unwrap().contains("vazou memória"),
        "d1: {}",
        diags[1]
    );
    let leak_detail = diags[1]["detail"].as_str().expect("detail do vazamento");
    assert!(leak_detail.contains("leaked") && leak_detail.contains("len: 10"), "d1: {}", diags[1]);

    assert_eq!(diags[2]["file"].as_str(), file.to_str());
    assert_eq!(diags[2]["line"].as_u64(), Some(12));
    assert!(
        diags[2]["message"]
            .as_str()
            .unwrap()
            .contains("derrubou o processo: index out of bounds: index 5, len 2"),
        "d2: {}",
        diags[2]
    );
    assert!(diags[2].get("detail").is_none(), "d2: {}", diags[2]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_projeto_devolve_expect_equal_vazamento_e_panico() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("d-multiproj", MULTI_FAIL_ZIG);
    let main = dir.join("src/main.zig");
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    assert_eq!(json["project"].as_str(), dir.to_str());
    let diags = json["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(
        diags.len(),
        3,
        "esperava 3 diagnósticos: {json}\nSTDERR:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(diags[0]["file"].as_str(), main.to_str());
    assert_eq!(diags[0]["line"].as_u64(), Some(3));
    assert!(diags[0]["message"].as_str().unwrap().ends_with("' falhou"), "d0: {}", diags[0]);
    assert_eq!(diags[0]["detail"].as_str(), Some("expected 3, found 2"));

    assert_eq!(diags[1]["file"].as_str(), main.to_str());
    assert_eq!(diags[1]["line"].as_u64(), Some(6));
    assert!(
        diags[1]["message"].as_str().unwrap().ends_with("' vazou memória"),
        "d1: {}",
        diags[1]
    );
    let leak_detail = diags[1]["detail"].as_str().expect("detail do vazamento");
    assert!(leak_detail.contains("leaked") && leak_detail.contains("len: 10"), "d1: {}", diags[1]);

    assert_eq!(diags[2]["file"].as_str(), main.to_str());
    assert_eq!(diags[2]["line"].as_u64(), Some(12));
    assert!(
        diags[2]["message"]
            .as_str()
            .unwrap()
            .contains("derrubou o processo: index out of bounds: index 5, len 2"),
        "d2: {}",
        diags[2]
    );

    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_erro_com_nota_devolve_notes_com_caminho_absoluto() {
    if !toolchain_available() {
        return;
    }
    let src = concat!(
        "fn soma(a: u32, b: u32) u32 { return a + b; }\n",
        "pub fn main() void {\n",
        "    const s: []const u8 = \"oi\";\n",
        "    const x: u32 = soma(s, 2);\n",
        "    _ = x;\n",
        "}\n",
    );
    let dir = zig_project("build-notes", "notas.zig", src);
    let file = dir.join("notas.zig");
    let out = run_bin(&["build", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    let d = diags
        .iter()
        .find(|d| d["message"].as_str().unwrap().contains("expected type 'u32'"))
        .unwrap_or_else(|| panic!("diagnóstico esperado ausente: {json}"));
    assert_eq!(d["file"].as_str(), file.to_str());
    assert_eq!(d["line"].as_u64(), Some(4));
    let notes = d["notes"].as_array().expect("esperava notes no diagnóstico");
    assert!(!notes.is_empty(), "notes vazio: {json}");
    assert_eq!(notes[0]["file"].as_str(), file.to_str());
    assert_eq!(notes[0]["line"].as_u64(), Some(1));
    assert!(
        notes[0]["message"].as_str().unwrap().contains("parameter type declared here"),
        "nota: {}",
        notes[0]
    );
    let _ = fs::remove_dir_all(&dir);
}

const EXIT3_ZIG: &str = concat!(
    "const std = @import(\"std\");\n",
    "test \"ok-__ANVIL_TAG__\" {}\n",
    "test \"sai-__ANVIL_TAG__\" {\n",
    "    std.process.exit(3);\n",
    "}\n",
    "test \"depois-__ANVIL_TAG__\" {}\n",
);

#[test]
fn test_solto_exit3_vira_queda_com_testes_restantes() {
    if !toolchain_available() {
        return;
    }
    let content = EXIT3_ZIG.replace("__ANVIL_TAG__", &format!("{}-solto-exit", std::process::id()));
    let dir = zig_project("test-exit3-solto", "sai.zig", &content);
    let file = dir.join("sai.zig");
    let out = run_bin(&["test", file.to_str().unwrap()], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    let diags = json.as_array().expect("esperava array");
    assert_eq!(
        diags.len(),
        1,
        "esperava 1 diagnóstico: {json}\nSTDERR:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(diags[0]["file"].as_str(), file.to_str());
    assert_eq!(diags[0]["line"].as_u64(), Some(3));
    assert!(
        diags[0]["message"]
            .as_str()
            .unwrap()
            .contains("derrubou o processo: código 3"),
        "d0: {}",
        diags[0]
    );
    assert_eq!(diags[0]["detail"].as_str(), Some("1 teste não rodou"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_projeto_exit3_vira_queda_localizada() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("d-exit3proj", EXIT3_ZIG);
    let main = dir.join("src/main.zig");
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "600000"], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    let json = stdout_json(&out);
    assert_eq!(json["project"].as_str(), dir.to_str());
    let diags = json["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(
        diags.len(),
        1,
        "esperava 1 diagnóstico: {json}\nSTDERR:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(diags[0]["file"].as_str(), main.to_str());
    assert_eq!(diags[0]["line"].as_u64(), Some(3));
    assert!(
        diags[0]["message"]
            .as_str()
            .unwrap()
            .contains("derrubou o processo: código 3"),
        "d0: {}",
        diags[0]
    );
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn toolchain_por_link_simbolico_aponta_para_o_codigo_do_usuario() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("tc-link", MULTI_FAIL_ZIG);
    let link = std::env::temp_dir().join(format!("anvil-tc-link-{}", std::process::id()));
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(toolchain_home(), &link).unwrap();
    let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", "600000"], &link);
    let json = stdout_json(&out);
    let main = dir.join("src/main.zig");
    for d in json["diagnostics"].as_array().unwrap() {
        assert_eq!(d["file"].as_str(), main.to_str(), "{d}");
    }
    let _ = fs::remove_file(&link);
    let _ = fs::remove_dir_all(&dir);
}

const TRAVA_ZIG: &str = r#"const std = @import("std");
pub fn main() void {}
test "ok" {}
test "falha" {
    try std.testing.expectEqual(@as(u8, 1), 2);
}
test "trava" {
    std.debug.print("cheguei\n", .{});
    while (true) {}
}
"#;

/// Confere que o teste travado e o que falhou antes dele aparecem, cada um na
/// própria linha.
fn assert_travado(diags: &serde_json::Value, main: &Path) {
    let achar = |trecho: &str| {
        let lista = diags.as_array().expect("lista de diagnósticos");
        lista
            .iter()
            .find(|d| d["message"].as_str().unwrap().contains(trecho))
            .unwrap_or_else(|| panic!("sem {trecho:?}: {diags}"))
            .clone()
    };
    let travou = achar("test.trava' travou: ");
    assert!(travou["message"].as_str().unwrap().contains("tempo limite"), "{travou}");
    assert_eq!(travou["file"].as_str(), main.to_str());
    assert_eq!(travou["line"], 7);
    assert_eq!(travou["detail"], "cheguei");
    assert_eq!(achar("test.falha' falhou")["line"], 5);
}

#[test]
fn teste_travado_em_arquivo_solto_e_nomeado() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("trava-solto", TRAVA_ZIG);
    let main = dir.join("src/main.zig");
    let args = ["test", main.to_str().unwrap(), "--single", "--timeout-ms", "12000"];
    let out = run_bin(&args, &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    assert_travado(&stdout_json(&out), &main);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn teste_travado_em_projeto_e_nomeado() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("trava-projeto", TRAVA_ZIG);
    let rodar = |limite: &str| {
        let out = run_bin(&["test", dir.to_str().unwrap(), "--timeout-ms", limite], &toolchain_home());
        assert_eq!(out.status.code(), Some(1));
        stdout_json(&out)["diagnostics"].clone()
    };
    // Máquina ocupada: a compilação pode não caber na folga de 20%. A mensagem
    // sugere aumentar o limite, e com ele maior o nome tem de aparecer.
    let mut diags = serde_json::Value::Null;
    for limite in ["15000", "40000", "75000"] {
        diags = rodar(limite);
        if !diags[0]["message"].as_str().unwrap().contains("aumente o limite") {
            break;
        }
    }
    assert_travado(&diags, &dir.join("src/main.zig"));
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

/// Passo padrão vazio: o Zig sai com 0 sem olhar o código. O `build` avisa, e
/// o `test` mostra o erro.
#[test]
fn build_de_projeto_que_nao_compila_nada_avisa() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("so-teste", "usingnamespace A;\n");
    let build_zig = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const m = b.createModule(.{ .root_source_file = b.path("src/main.zig"), .target = b.graph.host });
    b.step("test", "t").dependOn(&b.addRunArtifact(b.addTest(.{ .root_module = m })).step);
}
"#;
    fs::write(dir.join("build.zig"), build_zig).unwrap();
    let alvo = dir.to_str().unwrap();
    let out = run_bin(&["build", alvo], &toolchain_home());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let aviso = stdout_json(&out)["warning"].as_str().expect("sem warning").to_string();
    assert!(aviso.starts_with("nada foi compilado"), "{aviso}");
    assert!(stderr.contains("Aviso: nada foi compilado"), "{stderr}");
    assert!(!stderr.contains("Compilação concluída") && !stderr.contains("Build Summary"), "{stderr}");

    let out = run_bin(&["test", alvo], &toolchain_home());
    assert_eq!(out.status.code(), Some(1));
    assert!(!stdout_json(&out)["diagnostics"].as_array().unwrap().is_empty());
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);

    // Com executável no passo padrão, nada de aviso nem de resumo do Zig.
    let dir = make_project("com-exe", "pub fn main() void {}\n");
    let out = run_bin(&["build", dir.to_str().unwrap()], &toolchain_home());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stdout_json(&out).get("warning").is_none());
    assert!(stderr.contains("Compilação concluída") && !stderr.contains("Build Summary"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

/// Um teste que falharia em um arquivo importado não é coletado: o Zig sai com
/// 0, e o `test` precisa dizer que nada rodou.
#[test]
fn test_que_nao_roda_nenhum_teste_avisa() {
    if !toolchain_available() {
        return;
    }
    let dir = make_project("zero-testes", "const o = @import(\"outro.zig\");\npub fn main() void { o.f(); }\n");
    let main = dir.join("src/main.zig");
    fs::write(dir.join("src/outro.zig"), "pub fn f() void {}\ntest \"x\" { return error.Falha; }\n").unwrap();
    let rodar = |args: &[&str], code: i32| {
        let out = run_bin(args, &toolchain_home());
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(code), "{stderr}");
        (stdout_json(&out), stderr)
    };
    let projeto = ["test", dir.to_str().unwrap()];
    let solto = ["test", main.to_str().unwrap(), "--single"];

    let (json, stderr) = rodar(&projeto, 0);
    assert!(json["warning"].as_str().unwrap().starts_with("nenhum teste rodou"), "{json}");
    assert!(stderr.contains("Aviso: nenhum teste rodou"), "{stderr}");
    assert!(!stderr.contains("Todos os testes passaram"), "{stderr}");
    let (json, stderr) = rodar(&solto, 0);
    assert_eq!(json, serde_json::json!([]));
    assert!(stderr.contains("Aviso: nenhum teste rodou"), "{stderr}");

    // Seguindo o conselho do aviso, o teste é coletado e falha.
    let fonte = fs::read_to_string(&main).unwrap() + "test { _ = @import(\"outro.zig\"); }\n";
    fs::write(&main, fonte).unwrap();
    let (json, _) = rodar(&projeto, 1);
    assert!(json["diagnostics"][0]["message"].as_str().unwrap().contains("falhou"), "{json}");
    assert_project_clean(&dir);
    let _ = fs::remove_dir_all(&dir);
}

/// `print("{s}", .{1})` errado é acusado dentro de Io/Writer.zig; o
/// diagnóstico precisa apontar para a linha do usuário, solto ou em projeto.
#[test]
fn erro_acusado_dentro_da_std_aponta_para_o_usuario() {
    if !toolchain_available() {
        return;
    }
    let fonte = "const std = @import(\"std\");\npub fn main() void {\n    std.debug.print(\"{s}\\n\", .{1});\n}\n";
    let dir = make_project("erro-std", fonte);
    let main = dir.join("src/main.zig");
    let solto = run_bin(&["build", main.to_str().unwrap(), "--single"], &toolchain_home());
    let projeto = run_bin(&["build", dir.to_str().unwrap()], &toolchain_home());
    for diags in [stdout_json(&solto), stdout_json(&projeto)["diagnostics"].clone()] {
        let d = &diags[0];
        assert!(d["message"].as_str().unwrap().contains("invalid format string"), "{diags}");
        assert_eq!((d["file"].as_str(), d["line"].as_u64()), (main.to_str(), Some(3)), "{diags}");
        assert!(d["notes"][0]["file"].as_str().unwrap().ends_with("Io/Writer.zig"), "{diags}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Sem libc o erro diz como pedi-la; com `--libc` o arquivo solto compila,
/// testa e roda. Em projeto a opção é recusada e a dica é a do build.zig.
#[test]
fn opcao_libc_vale_so_para_arquivo_solto() {
    if !toolchain_available() {
        return;
    }
    let fonte = r#"const std = @import("std");
extern "c" fn puts(s: [*:0]const u8) c_int;
pub fn main() !void {
    const p = try std.heap.c_allocator.alloc(u8, 3);
    defer std.heap.c_allocator.free(p);
    _ = puts("oi da libc");
}
test "c" {
    std.heap.c_allocator.free(try std.heap.c_allocator.alloc(u8, 3));
}
"#;
    let dir = make_project("libc", fonte);
    let main = dir.join("src/main.zig");
    let main = main.to_str().unwrap();
    let rodar = |args: &[&str], code: i32| {
        let out = run_bin(args, &toolchain_home());
        assert_eq!(out.status.code(), Some(code), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
    };
    let dica = |v: &serde_json::Value| v[0]["detail"].as_str().unwrap_or_default().to_string();

    let sem = stdout_json(&rodar(&["build", main, "--single"], 1));
    assert!(dica(&sem).contains("--libc"), "{sem}");
    let projeto = stdout_json(&rodar(&["build", dir.to_str().unwrap()], 1));
    assert!(dica(&projeto["diagnostics"]).contains(".link_libc = true"), "{projeto}");

    rodar(&["build", main, "--single", "--libc"], 0);
    rodar(&["test", main, "--single", "--libc"], 0);
    let out = rodar(&["run", main, "--single", "--libc"], 0);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "oi da libc\n");

    for alvo in [main, dir.to_str().unwrap()] {
        let out = rodar(&["build", alvo, "--libc"], 2);
        assert!(String::from_utf8_lossy(&out.stderr).contains(".link_libc = true"));
    }
    let _ = fs::remove_dir_all(&dir);
}

//! Testes de integração do binário anvil-zig.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_anvil-zig");

/// Cria uma toolchain falsa em um diretório temporário único, com scripts
/// que imitam `zig version` e `zls --version`.
fn fake_toolchain(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("anvil-zig-test-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (dir, bin) in [("zig-0.17.1", "zig"), ("zls-0.17.1", "zls")] {
        let d = root.join(dir);
        fs::create_dir_all(&d).unwrap();
        let script = d.join(bin);
        fs::write(&script, "#!/bin/sh\necho 0.17.1\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    root
}

fn run_bin(args: &[&str], home: Option<&Path>) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    cmd.env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"));
    match home {
        Some(home) => {
            cmd.env("ANVIL_ZIG_HOME", home);
        }
        None => {
            cmd.env_remove("ANVIL_ZIG_HOME");
        }
    }
    cmd.output().unwrap()
}

#[test]
fn doctor_mostra_versao_e_caminho() {
    let home = fake_toolchain("ok");
    let out = run_bin(&["doctor"], Some(&home));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Zig 0.17.1"), "stdout: {stdout}");
    assert!(stdout.contains("ZLS 0.17.1"), "stdout: {stdout}");
    assert!(stdout.contains(&home.join("zig-0.17.1/zig").display().to_string()));
    assert!(stdout.contains(&home.join("zls-0.17.1/zls").display().to_string()));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn sem_toolchain_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_bin(&["doctor"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
}

#[test]
fn toolchain_parcial_tambem_sai_com_37() {
    let home = fake_toolchain("parcial");
    fs::remove_file(home.join("zls-0.17.1/zls")).unwrap();
    let out = run_bin(&["doctor"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("zls"), "stderr: {stderr}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn comando_desconhecido_sai_com_2() {
    let out = run_bin(&["nao-existe"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Comando desconhecido"), "stderr: {stderr}");
}

#[test]
fn sem_argumentos_mostra_uso() {
    let out = run_bin(&[], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig"), "stderr: {stderr}");
}

#[test]
fn doctor_com_toolchain_real_do_repositorio() {
    let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("toolchain");
    if !home.join("zig-0.17.1/zig").is_file() {
        // Toolchain real não instalada neste ambiente; nada a verificar.
        return;
    }
    let out = run_bin(&["doctor"], Some(&home));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Zig 0.17.1"), "stdout: {stdout}");
    assert!(stdout.contains("ZLS 0.17.1"), "stdout: {stdout}");
}

fn real_toolchain() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("toolchain")
}

fn real_toolchain_available() -> bool {
    real_toolchain().join("zig-0.17.1/zig").is_file()
}

#[test]
fn search_encontra_arraylist_na_lib_std() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["search", "ArrayList"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["truncated"], false);
    let matches = payload["matches"].as_array().unwrap();
    assert!(!matches.is_empty(), "payload: {payload}");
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
    assert!(canon["doc"].as_str().unwrap().contains("contiguous, growable list"));
}

#[test]
fn search_nome_desconhecido_devolve_lista_vazia_com_sucesso() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["search", "NaoExisteAnvilZig"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["matches"], serde_json::json!([]));
    assert_eq!(payload["truncated"], false);
}

#[test]
fn search_sem_argumento_sai_com_2() {
    let out = run_bin(&["search"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig search <nome>"), "stderr: {stderr}");
}

#[test]
fn search_sem_toolchain_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-search-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_bin(&["search", "ArrayList"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
}

/// Diretório temporário único com arquivos .zig de teste.
fn zig_project(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("anvil-zig-cli-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (name, content) in files {
        fs::write(dir.join(name), content).unwrap();
    }
    dir
}

#[test]
fn fmt_formata_no_lugar_e_segunda_chamada_nao_muda() {
    if !real_toolchain_available() {
        return;
    }
    let ugly_src = "const  x=1;\npub fn main() void {}\n";
    let dir = zig_project("fmt", &[("ugly.zig", ugly_src)]);
    let ugly = dir.join("ugly.zig");
    let arg = ugly.to_str().unwrap();

    let out = run_bin(&["fmt", arg], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["changed"], true);
    assert_eq!(payload["diagnostics"], serde_json::json!([]));
    let formatted = fs::read_to_string(&ugly).unwrap();
    assert!(formatted.contains("const x = 1;"), "conteúdo: {formatted}");

    let out = run_bin(&["fmt", arg], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["changed"], false);
    assert_eq!(payload["diagnostics"], serde_json::json!([]));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fmt_erro_de_sintaxe_sai_com_1_e_arquivo_intacto() {
    if !real_toolchain_available() {
        return;
    }
    let broken_src = "pub fn main() void {\n    const x = ;\n}\n";
    let dir = zig_project("fmt-broken", &[("broken.zig", broken_src)]);
    let broken = dir.join("broken.zig");
    let out = run_bin(&["fmt", broken.to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["changed"], false);
    let diags = payload["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty(), "payload: {payload}");
    assert_eq!(diags[0]["file"].as_str().unwrap(), broken.to_str().unwrap());
    assert_eq!(diags[0]["line"].as_u64(), Some(2));
    assert_eq!(fs::read_to_string(&broken).unwrap(), broken_src);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fmt_arquivo_inexistente_sai_com_2() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["fmt", "/tmp/nao-existe-anvil-zig/fmt.zig"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Arquivo não encontrado"), "stderr: {stderr}");
}

#[test]
fn fmt_sem_argumento_sai_com_2() {
    let out = run_bin(&["fmt"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig fmt <arquivo.zig>"), "stderr: {stderr}");
}

#[test]
fn fmt_sem_toolchain_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-fmt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_bin(&["fmt", "x.zig"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
}

#[test]
fn langref_encontra_comptime_em_texto_puro() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["langref", "comptime"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    // Texto puro: não é JSON e não contém tags HTML.
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).is_err());
    assert!(!stdout.contains("<p>"), "stdout: {stdout}");
    assert!(!stdout.contains("<span"), "stdout: {stdout}");
    assert!(stdout.contains("== comptime (#comptime) =="), "stdout: {stdout}");
    assert!(stdout.contains("compile-time"), "stdout: {stdout}");
}

#[test]
fn langref_termo_desconhecido_sai_zero_com_aviso() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["langref", "NaoExisteAnvilZig"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Nenhum trecho encontrado"), "stdout: {stdout}");
}

#[test]
fn langref_sem_argumento_sai_com_2() {
    let out = run_bin(&["langref"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig langref <termo>"), "stderr: {stderr}");
}

#[test]
fn langref_sem_toolchain_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-langref-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_bin(&["langref", "comptime"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
}

#[test]
fn cards_lista_as_fichas_verificadas_sem_toolchain() {
    let out = run_bin(&["cards"], None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let cards: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = cards.as_array().unwrap();
    assert!(arr.len() >= 30, "esperava >=30 fichas, veio {}", arr.len());
    let ids: Vec<&str> = arr.iter().map(|c| c["id"].as_str().unwrap()).collect();
    // As cinco originais continuam no início, na ordem.
    assert_eq!(&ids[..5], &["fs-cwd", "process-args", "heap-gpa", "thread-sleep", "child-run"]);
    for card in arr {
        assert!(!card["before"].as_str().unwrap().is_empty());
        assert!(!card["after"].as_str().unwrap().is_empty());
        assert!(!card["explanation"].as_str().unwrap().is_empty());
        // R6: toda ficha cita a origem.
        let source = card["source"].as_str().unwrap();
        assert!(
            source.starts_with("notas oficiais ") || source.contains("lib/std/"),
            "source inválido: {source}"
        );
    }
}

#[test]
fn cards_com_argumento_extra_sai_com_2() {
    let out = run_bin(&["cards", "extra"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig cards"), "stderr: {stderr}");
}

#[test]
fn search_nome_extinto_devolve_a_ficha() {
    if !real_toolchain_available() {
        return;
    }
    for (name, id) in [
        ("argsAlloc", "process-args"),
        ("GeneralPurposeAllocator", "heap-gpa"),
        ("getStdOut", "stdout-print"),
    ] {
        let out = run_bin(&["search", name], Some(&real_toolchain()));
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(payload["matches"], serde_json::json!([]), "nome: {name}");
        let cards = payload["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 1, "nome: {name}, payload: {payload}");
        assert_eq!(cards[0]["id"], id, "nome: {name}");
        assert!(cards[0]["before"].as_str().unwrap().contains(name) || name == "getStdOut");
        assert!(!cards[0]["after"].as_str().unwrap().is_empty());
        assert!(!cards[0]["source"].as_str().unwrap().is_empty());
    }
}

#[test]
fn search_sem_ficha_sugere_nomes_parecidos() {
    if !real_toolchain_available() {
        return;
    }
    let out = run_bin(&["search", "ArrayLst"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["matches"], serde_json::json!([]));
    assert_eq!(payload["cards"], serde_json::json!([]));
    let suggestions = payload["suggestions"].as_array().unwrap();
    assert!(!suggestions.is_empty(), "payload: {payload}");
    assert!(suggestions.len() <= 10);
    assert!(
        suggestions.iter().any(|s| s == "ArrayList"),
        "suggestions: {suggestions:?}"
    );
}

#[test]
fn notes_encontra_writergate_com_versao_em_texto_puro() {
    // Notas embutidas: não precisa de toolchain.
    let out = run_bin(&["notes", "writergate"], None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).is_err());
    assert!(stdout.contains("== Zig 0.15.1:"), "stdout: {stdout}");
    assert!(stdout.to_lowercase().contains("writergate"), "stdout: {stdout}");
    assert!(!stdout.contains("<p>"), "stdout: {stdout}");
}

#[test]
fn notes_fingerprint_vem_da_versao_0160() {
    let out = run_bin(&["notes", "fingerprint"], None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("== Zig 0.16.0:"), "stdout: {stdout}");
}

#[test]
fn notes_termo_desconhecido_sai_zero_com_aviso() {
    let out = run_bin(&["notes", "NaoExisteAnvilZig"], None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Nenhum trecho encontrado"), "stdout: {stdout}");
}

#[test]
fn notes_sem_argumento_sai_com_2() {
    let out = run_bin(&["notes"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Uso: anvil-zig notes <termo>"), "stderr: {stderr}");
}

// ---------- update (item 17): servidor local + pasta temporária ----------

/// Servidor HTTP local: uma requisição por arquivo registrado,
/// respondida com o corpo correspondente ao caminho (Connection: close).
fn spawn_http(
    listener: std::net::TcpListener,
    files: Vec<(String, Vec<u8>)>,
) -> std::thread::JoinHandle<()> {
    use std::io::{Read, Write};
    std::thread::spawn(move || {
        for _ in 0..files.len() {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                if req.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&req).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let body = files
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, b)| b.clone())
                .unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
        }
    })
}

fn serve_http(files: Vec<(String, Vec<u8>)>) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = spawn_http(listener, files);
    (base, handle)
}

/// Tarball .tar.xz com um falso zig-<version>/zig que sempre tem sucesso
/// (simula um Zig novo em que toda API antiga volta a compilar).
fn make_zig_tarball(tag: &str, version: &str) -> (PathBuf, String) {
    let base = std::env::temp_dir().join(format!("anvil-update-tar-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let inner = base.join(format!("zig-{version}"));
    fs::create_dir_all(&inner).unwrap();
    let zig = inner.join("zig");
    fs::write(&zig, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&zig, fs::Permissions::from_mode(0o755)).unwrap();
    let tar = base.join("zig.tar.xz");
    let out = Command::new("tar")
        .arg("-cJf")
        .arg(&tar)
        .arg("-C")
        .arg(&base)
        .arg(format!("zig-{version}"))
        .output()
        .unwrap();
    assert!(out.status.success(), "tar: {}", String::from_utf8_lossy(&out.stderr));
    let sum = Command::new("sha256sum").arg(&tar).output().unwrap();
    let sha = String::from_utf8_lossy(&sum.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    (tar, sha)
}

fn run_update(args: &[&str], home: &Path, index_url: &str) -> Output {
    Command::new(BIN)
        .args(args)
        .env("ANVIL_ZIG_HOME", home)
        .env("ANVIL_ZIG_INDEX_URL", index_url)
        .output()
        .unwrap()
}

fn update_index_json(base_url: &str, version: &str, sha: &str) -> Vec<u8> {
    let key = format!("{}-linux", std::env::consts::ARCH);
    serde_json::to_vec(&serde_json::json!({
        "master": {"version": "0.18.0-dev.1"},
        "0.17.1": {key.clone(): {"tarball": format!("{base_url}/old.tar.xz"), "shasum": "x"}},
        version: {key: {"tarball": format!("{base_url}/zig.tar.xz"), "shasum": sha}}
    }))
    .unwrap()
}

#[test]
fn update_mostra_a_estavel_mais_nova_sem_baixar() {
    let home = fake_toolchain("upd-check");
    let index = update_index_json("http://local", "9.9.9", "x");
    let (base, server) = serve_http(vec![("/index.json".into(), index)]);
    let out = run_update(&["update"], &home, &format!("{base}/index.json"));
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["current"], "0.17.1");
    assert_eq!(payload["latest"], "9.9.9");
    assert_eq!(payload["update_available"], true);
    assert!(payload.get("applied").is_none(), "payload: {payload}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn update_apply_sem_novidade_nao_instala_nada() {
    let home = fake_toolchain("upd-same");
    let key = format!("{}-linux", std::env::consts::ARCH);
    let index = serde_json::to_vec(&serde_json::json!({
        "master": {},
        "0.17.1": {key: {"tarball": "http://local/zig.tar.xz", "shasum": "x"}}
    }))
    .unwrap();
    let (base, server) = serve_http(vec![("/index.json".into(), index)]);
    let out = run_update(&["update", "--apply"], &home, &format!("{base}/index.json"));
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["update_available"], false);
    assert_eq!(payload["applied"], false);
    assert!(!home.join("zig-9.9.9").exists());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn update_apply_instala_ao_lado_e_lista_fichas_vencidas() {
    let home = fake_toolchain("upd-apply");
    let (tar, sha) = make_zig_tarball("apply", "9.9.9");
    let tar_bytes = fs::read(&tar).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let index = update_index_json(&base, "9.9.9", &sha);
    let server = spawn_http(
        listener,
        vec![("/index.json".into(), index), ("/zig.tar.xz".into(), tar_bytes)],
    );
    let out = run_update(&["update", "--apply"], &home, &format!("{base}/index.json"));
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["applied"], true, "payload: {payload}");
    assert_eq!(payload["sha256"], sha);
    let installed = home.join("zig-9.9.9");
    assert_eq!(payload["installed"], installed.to_str().unwrap());
    assert!(installed.join("zig").is_file());
    // O falso Zig novo compila tudo: o "antes" de toda ficha volta a
    // compilar, então todas as fichas vencem.
    let expired = payload["expired_cards"].as_array().unwrap();
    assert!(expired.len() >= 30, "expired: {expired:?}");
    assert!(expired.iter().any(|c| c == "fs-cwd"));
    assert_eq!(payload["check_errors"], serde_json::json!([]));
    // A toolchain atual continua intacta, ao lado da nova.
    assert!(home.join("zig-0.17.1/zig").is_file());
    assert_eq!(
        fs::read_to_string(home.join("zig-0.17.1/zig")).unwrap(),
        "#!/bin/sh\necho 0.17.1\n"
    );
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(tar.parent().unwrap());
}

#[test]
fn update_apply_sha256_errado_nao_instala() {
    let home = fake_toolchain("upd-badsha");
    let (tar, _sha) = make_zig_tarball("badsha", "9.9.9");
    let tar_bytes = fs::read(&tar).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let index = update_index_json(&base, "9.9.9", &"0".repeat(64));
    let server = spawn_http(
        listener,
        vec![("/index.json".into(), index), ("/zig.tar.xz".into(), tar_bytes)],
    );
    let out = run_update(&["update", "--apply"], &home, &format!("{base}/index.json"));
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sha256"), "stderr: {stderr}");
    assert!(!home.join("zig-9.9.9").exists(), "instalou apesar do sha errado");
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(tar.parent().unwrap());
}

#[test]
fn update_flag_desconhecida_sai_com_2() {
    let home = fake_toolchain("upd-uso");
    let out = run_bin(&["update", "--bogus"], Some(&home));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Uso: anvil-zig update"));
    let out = run_bin(&["update", "--apply", "extra"], Some(&home));
    assert_eq!(out.status.code(), Some(2));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn update_sem_toolchain_sai_com_37() {
    let home = std::env::temp_dir().join(format!("anvil-zig-ausente-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let out = run_update(&["update"], &home, "http://127.0.0.1:1/index.json");
    assert_eq!(out.status.code(), Some(37));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Toolchain não encontrada"));
}

// ---------- seleção de versão da toolchain (item D) ----------

/// Toolchain falsa com várias versões: cada entrada é (prefixo, versão, texto
/// que o script ecoa ao ser chamado com `version`/`--version`).
fn versioned_toolchain(tag: &str, installs: &[(&str, &str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!("anvil-ver-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (prefix, ver, echo) in installs {
        let d = root.join(format!("{prefix}-{ver}"));
        fs::create_dir_all(&d).unwrap();
        let script = d.join(prefix);
        fs::write(&script, format!("#!/bin/sh\necho {echo}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    root
}

fn run_doctor(home: &Path, version: Option<&str>) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.arg("doctor")
        .env("ANVIL_ZIG_HOME", home)
        .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"));
    match version {
        Some(v) => {
            cmd.env("ANVIL_ZIG_VERSION", v);
        }
        None => {
            cmd.env_remove("ANVIL_ZIG_VERSION");
        }
    }
    cmd.output().unwrap()
}

#[test]
fn doctor_escolhe_a_maior_versao_instalada() {
    let home = versioned_toolchain(
        "max",
        &[
            ("zig", "0.17.2", "0.17.2"),
            ("zig", "0.17.10", "0.17.10"),
            ("zls", "0.17.1", "0.17.1"),
            ("zls", "0.17.9", "0.17.9"),
        ],
    );
    let out = run_doctor(&home, None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Zig 0.17.10"), "stdout: {stdout}");
    assert!(stdout.contains("zig-0.17.10/zig"), "stdout: {stdout}");
    assert!(stdout.contains("ZLS 0.17.9"), "stdout: {stdout}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn doctor_respeita_anvil_zig_version() {
    let home = versioned_toolchain(
        "pin",
        &[("zig", "0.17.2", "0.17.2"), ("zig", "0.17.10", "0.17.10"), ("zls", "0.17.1", "0.17.1")],
    );
    let out = run_doctor(&home, Some("0.17.2"));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Zig 0.17.2"), "stdout: {stdout}");
    assert!(stdout.contains("zig-0.17.2/zig"), "stdout: {stdout}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn doctor_versao_fixada_ausente_sai_com_37_e_caminho_claro() {
    let home = versioned_toolchain("missing", &[("zig", "0.17.1", "0.17.1"), ("zls", "0.17.1", "0.17.1")]);
    let out = run_doctor(&home, Some("0.99.0"));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("zig-0.99.0/zig"), "stderr: {stderr}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn doctor_avisa_quando_versoes_de_zig_e_zls_diferem() {
    let home = versioned_toolchain("warn", &[("zig", "0.17.1", "0.17.1"), ("zls", "0.16.0", "0.16.0")]);
    let out = run_doctor(&home, None);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("aviso"), "stdout: {stdout}");
    assert!(stdout.contains("0.17.1") && stdout.contains("0.16.0"));
    let _ = fs::remove_dir_all(&home);
}

// ---------- members (ZLS) e search qualificado ----------

fn real_zls_available() -> bool {
    real_toolchain_available() && real_toolchain().join("zls-0.17.1/zls").is_file()
}

#[test]
fn members_std_process_init_mostra_seis_campos_e_minimal() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(&["members", "std.process.Init"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("std.process.Init\n"), "stdout: {stdout}");
    assert!(stdout.contains("campos:\n"), "stdout: {stdout}");
    for campo in ["minimal:", "arena:", "gpa:", "io:", "environ_map:", "preopens:"] {
        assert!(stdout.contains(&format!("  {campo}")), "falta {campo} em:\n{stdout}");
    }
    assert!(stdout.contains("tipos e constantes:\n"), "stdout: {stdout}");
    assert!(stdout.contains("  Minimal: type"), "stdout: {stdout}");
    assert!(!stdout.contains("funções:\n"), "seção vazia não deve aparecer:\n{stdout}");
}

#[test]
fn members_std_io_dir_com_grep_openfile_mostra_doc_inteira() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(&["members", "std.Io.Dir", "--grep", "openFile"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("funções:\n"), "stdout: {stdout}");
    assert!(stdout.contains("  fn openFile(dir: Dir"), "stdout: {stdout}");
    // <= 5 membros filtrados: documentação completa indentada embaixo.
    assert!(stdout.contains("    Opens a file"), "stdout: {stdout}");
    assert!(stdout.contains("    To create a new file"), "stdout: {stdout}");
    assert!(!stdout.contains("campos:\n"), "stdout: {stdout}");
}

#[test]
fn members_std_arraylist_u8_traz_items_e_append_sem_duplicar() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(&["members", "std.ArrayList(u8)"], Some(&real_toolchain()));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("campos:\n"), "stdout: {stdout}");
    assert!(stdout.contains("  items: []u8"), "stdout: {stdout}");
    assert!(stdout.contains("funções:\n"), "stdout: {stdout}");
    assert!(stdout.contains("  fn append("), "stdout: {stdout}");
    let append_count = stdout.lines().filter(|l| l.starts_with("  fn append(")).count();
    assert_eq!(append_count, 1, "append duplicado:\n{stdout}");
}

#[test]
fn members_filtro_sem_resultado_nao_e_erro_e_informa_total() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(
        &["members", "std.process.Init", "--grep", "naoExisteAnvil"],
        Some(&real_toolchain()),
    );
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Nenhum membro encontrado com 'naoExisteAnvil'"), "stdout: {stdout}");
    assert!(stdout.contains("7 membros"), "stdout: {stdout}");
}

#[test]
fn members_tipo_inexistente_sai_1_com_prefixo_sugestoes_e_ficha() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(&["members", "std.process.Initt"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("std.process existe, mas não tem 'Initt'"), "stderr: {stderr}");
    assert!(stderr.contains("Init"), "stderr: {stderr}");

    let out = run_bin(&["members", "std.fs.Dir"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("std.fs existe, mas não tem 'Dir'"), "stderr: {stderr}");
    assert!(stderr.contains("Ficha de migração (fs-cwd)"), "stderr: {stderr}");
}

#[test]
fn members_tipo_sem_std_ou_invalido_sai_2() {
    for bad in ["process.Init", "Init", "std.process.Init;", "std.process.Init\nconst x = 1"] {
        let out = run_bin(&["members", bad], Some(&real_toolchain()));
        assert_eq!(out.status.code(), Some(2), "tipo={bad:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.is_empty(), "stderr vazio para {bad:?}");
    }
    let out = run_bin(&["members", "process.Init"], None);
    assert!(String::from_utf8_lossy(&out.stderr).contains("std.process.Init"));
}

#[test]
fn members_sem_zls_sai_com_37() {
    let home = fake_toolchain("members-nozls");
    fs::remove_file(home.join("zls-0.17.1/zls")).unwrap();
    let out = run_bin(&["members", "std.process.Init"], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
    assert!(stderr.contains("zls"), "stderr: {stderr}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn search_nome_qualificado_sai_2_com_chamada_members() {
    let out = run_bin(&["search", "std.Io.Dir.openFile"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("anvil-zig members std.Io.Dir --grep openFile"), "stderr: {stderr}");

    let out = run_bin(&["search", "std.process.Init"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("anvil-zig members std.process.Init"), "stderr: {stderr}");
}

#[test]
fn members_funcao_comum_nao_sugere_u8_e_funcao_de_tipo_sugere() {
    if !real_zls_available() {
        return;
    }
    let out = run_bin(&["members", "std.Io.Dir.openFile"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("é uma função"), "stderr: {stderr}");
    assert!(stderr.contains("fn openFile("), "stderr: {stderr}");
    assert!(!stderr.contains("(u8)"), "não deve sugerir (u8): {stderr}");

    let out = run_bin(&["members", "std.ArrayList"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("std.ArrayList(u8)"), "stderr: {stderr}");
}

// ---------- scan (Camada 1 + Camada 2) ----------

#[test]
fn scan_cli_arquivo_limpo_projeto_com_subpasta_inexistente_e_sem_zls() {
    if !real_zls_available() {
        return;
    }
    let base = std::env::temp_dir().join(format!("anvil-cli-scan-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::create_dir_all(base.join(".git")).unwrap();
    fs::create_dir_all(base.join("zig-out")).unwrap();
    fs::create_dir_all(base.join("zig-pkg")).unwrap();

    // Arquivo limpo -> exit 0.
    let limpo = base.join("limpo.zig");
    fs::write(&limpo, concat!(
        "const std = @import(\"std\");\n",
        "// std.fs.cwd() @cImport usingnamespace void{}\n",
        "const txt = \"std.io.getStdIn() @Type .Monotonic\";\n",
        "pub fn main(init: std.process.Init) !void {\n",
        "    _ = txt;\n",
        "    try std.Io.sleep(init.io, .fromMilliseconds(1), .awake);\n",
        "}\n",
    )).unwrap();
    let out = run_bin(&["scan", limpo.to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let payload: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(payload["files"], 1);
    assert_eq!(payload["findings"], serde_json::json!([]));
    assert_eq!(payload["cards"], serde_json::json!([]));
    assert_eq!(payload["truncated"], false);

    // Projeto com subpasta, pastas ignoradas, link simbólico, apelido redefinido e achados -> exit 1.
    fs::write(base.join(".git/x.zig"), "const a = @cImport(\"\");\n").unwrap();
    fs::write(base.join("zig-out/x.zig"), "const a = @cImport(\"\");\n").unwrap();
    fs::write(base.join("zig-pkg/x.zig"), "const a = @cImport(\"\");\n").unwrap();
    fs::write(base.join("src/velho.zig"), concat!(
        "const std = @import(\"std\");\n",
        "const fs = std.fs;\n",
        "fn com_param(fs: anytype) void { _ = fs.cwd(); }\n",
        "pub fn main() !void {\n",
        "    _ = std.io.getStdIn();\n",
        "    _ = std.io.getStdIn();\n",
        "    _ = std.process.Initt;\n",
        "    const v = void{};\n",
        "    _ = v;\n",
        "}\n",
    )).unwrap();
    let out = run_bin(&["scan", base.to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim().lines().count(), 1, "JSON deveria ser compacto: {stdout}");
    let payload: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(payload["files"], 2);
    assert_eq!(payload["truncated"], false);
    let findings = payload["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 4, "payload: {payload}");
    // std.io.getStdIn citado 2x -> ficha stdin-read aparece uma vez só em cards.
    let cards = payload["cards"].as_array().unwrap();
    let card_ids: Vec<&str> = cards.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(card_ids, vec!["stdin-read", "void"]);
    let typo = findings.iter().find(|f| f["name"] == "std.process.Initt").unwrap();
    assert!(typo["card"].is_null());
    assert!(typo["suggestions"].as_array().unwrap().iter().any(|s| s == "Init"));
    let stdin_f = findings.iter().find(|f| f["card"] == "stdin-read").unwrap();
    assert!(stdin_f.get("suggestions").is_none());

    // Arquivo inexistente -> exit 2.
    let out = run_bin(&["scan", "/nao-existe-anvil-cli-scan"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(2));

    // Sem ZLS -> exit 37 (mesmo erro que members).
    let home = fake_toolchain("scan-nozls");
    fs::remove_file(home.join("zls-0.17.1/zls")).unwrap();
    let out = run_bin(&["scan", limpo.to_str().unwrap()], Some(&home));
    assert_eq!(out.status.code(), Some(37));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Toolchain não encontrada"), "stderr: {stderr}");
    assert!(stderr.contains("zls"), "stderr: {stderr}");

    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&home);
}

// ---------- run (CLI interativo) ----------

#[test]
fn cli_run_codigo_saida_7_pipe_args_sinal_erro_compilacao_e_dois_bins() {
    if !real_toolchain_available() {
        return;
    }
    use std::io::Write;
    use std::process::Stdio;

    let exit7 = "const std = @import(\"std\");\npub fn main() void { std.process.exit(7); }\n";
    let pipe_args = concat!(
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
    let panic_src = "pub fn main() void { @panic(\"boom\"); }\n";
    let bad_src = "pub fn main() void { const x: u8 = 300; _ = x; }\n";
    let dir = zig_project(
        "cli-run",
        &[
            ("exit7.zig", exit7),
            ("pipe.zig", pipe_args),
            ("panic.zig", panic_src),
            ("bad.zig", bad_src),
        ],
    );

    // Código de saída 7.
    let out = run_bin(&["run", dir.join("exit7.zig").to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(7), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    // Pipe na entrada + argumentos com espaço e --help após --.
    let mut child = Command::new(BIN)
        .args(["run", dir.join("pipe.zig").to_str().unwrap(), "--", "ola mundo", "--help"])
        .env("ANVIL_ZIG_HOME", real_toolchain())
        .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"linha 1\nlinha 2\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "[ola mundo]\n[--help]\nlinha 1\nlinha 2\n");

    // Pânico (SIGABRT = 6) -> 128 + 6 = 134.
    let out = run_bin(&["run", dir.join("panic.zig").to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(134), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    // Falha de compilação -> imprime mesmo JSON do build em stdout e sai com 1.
    let out = run_bin(&["run", dir.join("bad.zig").to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let diags: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(diags.as_array().unwrap().iter().any(|d| d["message"].as_str().unwrap().contains("cannot represent")));

    // Projeto com dois executáveis: exige --bin, e funciona com --bin beta.
    let proj = std::env::temp_dir().join(format!("anvil-cli-run-proj-{}", std::process::id()));
    let _ = fs::remove_dir_all(&proj);
    fs::create_dir_all(proj.join("src")).unwrap();
    fs::write(
        proj.join("build.zig"),
        r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    for ([_][2][]const u8{ .{ "alfa", "src/a.zig" }, .{ "beta", "src/b.zig" } }) |p| {
        const exe = b.addExecutable(.{
            .name = p[0],
            .root_module = b.createModule(.{
                .root_source_file = b.path(p[1]),
                .target = b.graph.host,
                .optimize = .Debug,
            }),
        });
        b.installArtifact(exe);
    }
}
"#,
    )
    .unwrap();
    fs::write(
        proj.join("build.zig.zon"),
        ".{ .name = .demo, .version = \"0.0.0\", .fingerprint = 0xd642dfa0649c3741, .paths = .{ \"build.zig\", \"build.zig.zon\", \"src\" } }\n",
    )
    .unwrap();
    fs::write(proj.join("src/a.zig"), "pub fn main() void {}\n").unwrap();
    fs::write(
        proj.join("src/b.zig"),
        "const std = @import(\"std\");\npub fn main(init: std.process.Init) !void { try std.Io.File.stdout().writeStreamingAll(init.io, \"ok-beta\\n\"); }\n",
    )
    .unwrap();

    let out = run_bin(&["run", proj.to_str().unwrap()], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("alfa") && err.contains("beta"), "stderr: {err}");

    let out = run_bin(&["run", proj.to_str().unwrap(), "--bin", "beta"], Some(&real_toolchain()));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok-beta\n");

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&proj);
}

#[test]
fn cli_run_ctrl_c_encerra_os_dois_e_remove_pasta_temporaria() {
    if !real_toolchain_available() {
        return;
    }
    use std::process::Stdio;
    let dir = zig_project("cli-run-sigint", &[("loop.zig", "pub fn main() void { while (true) {} }\n")]);
    let mut child = Command::new(BIN)
        .args(["run", dir.join("loop.zig").to_str().unwrap()])
        .env("ANVIL_ZIG_HOME", real_toolchain())
        .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let apid = child.id();
    let prefix = format!("anvil-zig-run-{apid}-");

    // Espera o binário compilado <tempdir>/out realmente iniciar.
    let mut started = false;
    for _ in 0..300 {
        let ps = Command::new("ps").args(["-eo", "cmd"]).output().unwrap();
        let text = String::from_utf8_lossy(&ps.stdout);
        if text.lines().any(|l| l.contains(&prefix) && l.contains("/out")) {
            started = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(started, "binário compilado não iniciou a tempo");

    let _ = Command::new("kill").args(["-INT", &apid.to_string()]).status();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(130), "status: {status:?}");

    let leftover: Vec<String> = std::env::temp_dir()
        .read_dir()
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    assert!(leftover.is_empty(), "pasta temporária deixada para trás: {leftover:?}");

    let ps = Command::new("ps").args(["-eo", "pid,cmd"]).output().unwrap();
    let text = String::from_utf8_lossy(&ps.stdout);
    let orphans: Vec<&str> = text
        .lines()
        .filter(|l| l.contains(&prefix) && !l.contains("ps -eo"))
        .collect();
    assert!(orphans.is_empty(), "processos órfãos após Ctrl+C: {orphans:?}");

    let _ = fs::remove_dir_all(&dir);
}

/// Roda um programa que trata o SIGINT, manda `sinais` Ctrl+C ao `anvil-zig`
/// e devolve o código de saída e quanto tempo levou para encerrar.
fn run_com_ctrl_c(tag: &str, ao_receber: &str, sinais: usize) -> (Option<i32>, std::time::Duration) {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let fonte = format!(
        r#"const std = @import("std");
var parar: std.atomic.Value(bool) = .init(false);
fn aoSinal(_: std.posix.SIG) callconv(.c) void {{
    parar.store(true, .seq_cst);
}}
pub fn main(init: std.process.Init) !void {{
    std.posix.sigaction(.INT, &.{{ .handler = .{{ .handler = aoSinal }}, .mask = std.posix.sigemptyset(), .flags = 0 }}, null);
    std.debug.print("pronto\n", .{{}});
    while (!parar.load(.seq_cst)) std.atomic.spinLoopHint();
    {ao_receber}
}}
"#
    );
    let dir = zig_project(tag, &[("p.zig", &fonte)]);
    let mut child = Command::new(BIN)
        .args(["run", dir.join("p.zig").to_str().unwrap()])
        .env("ANVIL_ZIG_HOME", real_toolchain())
        .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut linha = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    stderr.read_line(&mut linha).unwrap();
    if linha.trim() != "pronto" {
        let out = child.wait_with_output().unwrap();
        panic!("não iniciou: {linha}{}", String::from_utf8_lossy(&out.stdout));
    }
    let inicio = Instant::now();
    for i in 0..sinais {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
    }
    let code = child.wait().unwrap().code();
    let _ = fs::remove_dir_all(&dir);
    (code, inicio.elapsed())
}

#[test]
fn cli_run_ctrl_c_espera_o_programa_encerrar_sozinho() {
    if !real_toolchain_available() {
        return;
    }
    let (code, tempo) = run_com_ctrl_c(
        "sigint-limpo",
        "try std.Io.sleep(init.io, .fromMilliseconds(1500), .awake);\n    std.process.exit(7);",
        1,
    );
    assert_eq!(code, Some(7), "o programa deveria sair por conta própria");
    assert!(tempo.as_millis() >= 1400, "{tempo:?}");
}

#[test]
fn cli_run_segundo_ctrl_c_mata_na_hora() {
    if !real_toolchain_available() {
        return;
    }
    let (code, tempo) =
        run_com_ctrl_c("sigint-duplo", "_ = init;\n    while (true) std.atomic.spinLoopHint();", 2);
    assert_eq!(code, Some(130));
    assert!(tempo.as_secs() < 5, "{tempo:?}");
}

// ---------- Item 5 (CLI): cards --grep, langref/notes/members tetos, JSON formatado ----------

#[test]
fn cli_cards_grep_e_json_formatado() {
    // Sem opção: JSON formatado (várias linhas) com todas as 63+ fichas.
    let all = run_bin(&["cards"], None);
    assert!(all.status.success());
    let stdout = String::from_utf8_lossy(&all.stdout);
    assert!(stdout.lines().count() > 10, "cards sem opção deve continuar formatado");
    let arr: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(arr.as_array().unwrap().len() >= 63);

    // --grep id exato: traz só aquela ficha, formatada.
    let exact = run_bin(&["cards", "--grep", "heap-page-size"], None);
    assert!(exact.status.success());
    let out_exact = String::from_utf8_lossy(&exact.stdout);
    assert!(out_exact.lines().count() > 1, "cards --grep deve continuar formatado");
    let exact_val: serde_json::Value = serde_json::from_str(&out_exact).unwrap();
    assert_eq!(exact_val.as_array().unwrap().len(), 1);
    assert_eq!(exact_val[0]["id"], "heap-page-size");

    // --grep termo amplo: no máximo 8 fichas + linha dizendo quantas ficaram de fora.
    let many = run_bin(&["cards", "--grep", "std"], None);
    assert!(many.status.success());
    let out_many = String::from_utf8_lossy(&many.stdout);
    let last_line = out_many.trim_end().lines().last().unwrap();
    assert!(last_line.contains("ficaram de fora"), "{last_line}");
    let json_part = out_many.trim_end().strip_suffix(last_line).unwrap().trim();
    let many_val: serde_json::Value = serde_json::from_str(json_part).unwrap();
    assert_eq!(many_val.as_array().unwrap().len(), 8);

    // --grep sem resultado: sai 0 com aviso.
    let none = run_bin(&["cards", "--grep", "nao-existe-anvil"], None);
    assert!(none.status.success());
    assert!(String::from_utf8_lossy(&none.stdout).contains("Nenhuma ficha encontrada"));

    // --grep sem valor: sai 2.
    let bad = run_bin(&["cards", "--grep"], None);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn cli_langref_notes_members_tetos_e_search_formatado() {
    // notes Io: mesma saída do MCP, começa por 0.17.0/0.16.0, sem "Version", <= 9000.
    let out_notes = run_bin(&["notes", "Io"], None);
    assert!(out_notes.status.success());
    let notes_txt = String::from_utf8_lossy(&out_notes.stdout);
    assert!(
        notes_txt.starts_with("== Zig 0.17.0:") || notes_txt.starts_with("== Zig 0.16.0:"),
        "início: {}",
        notes_txt.lines().next().unwrap_or("")
    );
    assert!(!notes_txt.contains("Version"), "{notes_txt}");
    assert!(notes_txt.trim_end().chars().count() <= 9_000);

    if !real_toolchain_available() {
        return;
    }

    // langref @splat: subseção @splat primeiro, <= 9000.
    let out_splat = run_bin(&["langref", "@splat"], Some(&real_toolchain()));
    assert!(out_splat.status.success());
    let splat_txt = String::from_utf8_lossy(&out_splat.stdout);
    assert!(splat_txt.starts_with("== @splat (#splat) =="));
    assert!(splat_txt.trim_end().chars().count() <= 9_000);

    // search na CLI continua formatado (multi-linha).
    let out_search = run_bin(&["search", "ArrayList"], Some(&real_toolchain()));
    assert!(out_search.status.success());
    assert!(String::from_utf8_lossy(&out_search.stdout).lines().count() > 5);

    if !real_zls_available() {
        return;
    }

    // members std.Io.Dir e std.os.linux: <= 12000 e cada linha <= 200.
    for ty in ["std.Io.Dir", "std.os.linux"] {
        let out = run_bin(&["members", ty], Some(&real_toolchain()));
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let txt = String::from_utf8_lossy(&out.stdout);
        assert!(txt.trim_end().chars().count() <= 12_000, "{ty} len={}", txt.chars().count());
        for line in txt.lines() {
            assert!(line.chars().count() <= 200, "{ty} linha > 200: {line}");
        }
    }
}

/// Rodar de dentro do projeto é o caso normal de uma IA: o ZLS não pode criar
/// `.zig-cache` ali, e `ANVIL_ZIG_HOME` relativo continua valendo.
#[test]
fn zls_rodando_de_dentro_do_projeto_nao_cria_nada_na_pasta() {
    if !real_zls_available() {
        return;
    }
    let dir = zig_project(
        "zls-cwd",
        &[
            ("build.zig", "const std = @import(\"std\");\npub fn build(b: *std.Build) void {\n    _ = b;\n}\n"),
            ("main.zig", "const std = @import(\"std\");\npub fn main() void {\n    std.debug.print(\"oi\\n\", .{});\n}\n"),
        ],
    );
    std::os::unix::fs::symlink(real_toolchain(), dir.join("tc")).unwrap();
    let mut results = Vec::new();
    for args in [&["scan", "."][..], &["members", "std.process.Init"], &["build", "main.zig", "--single"]] {
        let out = Command::new(BIN)
            .args(args)
            .current_dir(&dir)
            .env("ANVIL_ZIG_HOME", "tc")
            .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
            .output()
            .unwrap();
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        results.push((args, out, names));
    }
    let _ = fs::remove_file(dir.join("tc"));
    let _ = fs::remove_dir_all(&dir);
    for (args, out, names) in results {
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(names, ["build.zig", "main.zig", "tc"], "{args:?} criou algo no projeto");
    }
}

// ---------------------------------------------------------------------------
// Uso no terminal: ajuda, saída fechada, argumentos e variáveis de ambiente
// ---------------------------------------------------------------------------

#[test]
fn ajuda_e_versao_saem_no_stdout_com_codigo_0() {
    for args in [&["--help"][..], &["-h"], &["help"], &["build", "--help"]] {
        let out = run_bin(args, None);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("Uso: anvil-zig"), "{args:?}");
    }
    let out = run_bin(&["--version"], None);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("anvil-zig {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn saida_fechada_pelo_leitor_nao_derruba_o_programa() {
    use std::process::Stdio;
    let mut child = Command::new(BIN)
        .arg("cards")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // como `anvil-zig cards | head` depois do head sair
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn argumento_que_nao_e_utf8_sai_com_2_sem_panico() {
    use std::os::unix::ffi::OsStrExt;
    let out = Command::new(BIN)
        .arg("build")
        .arg(std::ffi::OsStr::from_bytes(b"\xff.zig"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("UTF-8"), "{stderr}");
}

#[test]
fn termo_vazio_ou_nome_invalido_sai_com_2() {
    for args in [["notes", ""], ["langref", " "], ["search", ""], ["search", "*"]] {
        let out = run_bin(&args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn variaveis_de_ambiente_vazias_contam_como_nao_definidas() {
    let home = fake_toolchain("env-vazio");
    let base = home.join("base");
    fs::create_dir_all(&base).unwrap();
    std::os::unix::fs::symlink(&home, base.join("toolchain")).unwrap();
    let out = Command::new(BIN)
        .arg("doctor")
        .current_dir(&base)
        .env("ANVIL_ZIG_HOME", "")
        .env("ANVIL_ZIG_VERSION", "")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn pasta_sem_build_zig_explica_o_motivo() {
    let home = fake_toolchain("pasta-solta");
    let out = run_bin(&["build", home.to_str().unwrap()], Some(&home));
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("não tem build.zig"), "{stderr}");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn fmt_de_pasta_explica_que_precisa_de_arquivo() {
    let home = fake_toolchain("fmt-pasta");
    let out = run_bin(&["fmt", home.to_str().unwrap()], Some(&home));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("é uma pasta"));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn cache_relativo_nao_cria_pasta_ao_lado_do_codigo() {
    // O zig falso cria o cache onde mandarem, como o de verdade.
    let home = fake_toolchain("cache-rel");
    let zig = home.join("zig-0.17.1/zig");
    fs::write(&zig, "#!/bin/sh\nmkdir -p \"$ZIG_GLOBAL_CACHE_DIR/usado\"\n").unwrap();
    let src = home.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.zig"), "pub fn main() void {}\n").unwrap();
    let out = Command::new(BIN)
        .args(["build", "src/a.zig"])
        .current_dir(&home)
        .env("ANVIL_ZIG_HOME", &home)
        .env("ANVIL_ZIG_CACHE_DIR", "meucache")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(home.join("meucache/global/usado").is_dir());
    assert!(!src.join("meucache").exists(), "cache criado ao lado do código");
    let _ = fs::remove_dir_all(&home);
}

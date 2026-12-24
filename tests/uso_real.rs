//! Falhas achadas no uso real pelo MCP, com a toolchain de verdade: arquivo
//! fora do build, módulos importados por nome, cancelamento, opções de build.

mod comum;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use comum::toolchain_home;
use serde_json::{json, Value};

const BUILD: &str = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const nome = b.option([]const u8, "nome", "x") orelse "padrao";
    const opts = b.addOptions();
    opts.addOption([]const u8, "nome", nome);
    const util = b.addModule("util", .{ .root_source_file = b.path("src/util.zig"), .target = target, .optimize = optimize });
    util.addIncludePath(b.path("src"));
    const exe = b.addExecutable(.{ .name = "app", .root_module = b.createModule(.{
        .root_source_file = b.path("src/main.zig"), .target = target, .optimize = optimize,
        .imports = &.{ .{ .name = "util", .module = util }, .{ .name = "opts", .module = opts.createModule() } },
    }) });
    exe.root_module.addIncludePath(b.path("src"));
    b.installArtifact(exe);
    const filters = b.option([]const []const u8, "test-filter", "x") orelse &.{};
    const t = b.addTest(.{ .root_module = util, .filters = filters });
    b.step("test", "t").dependOn(&b.addRunArtifact(t).step);
}
"#;
const MAIN: &str = r#"const std = @import("std");
const util = @import("util");
pub fn main() void {
    std.debug.print("{s} {d}\n", .{ @import("opts").nome, util.soma(2, 3) });
}
"#;
const UTIL: &str = r#"const std = @import("std");
/// Soma dois números.
pub fn soma(a: i32, b: i32) i32 {
    return a + b;
}
pub const Ponto = struct { x: i32, y: i32 };
test "soma" {
    std.debug.print("VALOR={d}\n", .{soma(2, 3)});
}
"#;
const ORFAO: &str = r#"const std = @import("std");
pub fn f() u8 {
    const x: u8 = "a";
    return x;
}
test "falha" {
    try std.testing.expect(false);
}
"#;

fn available() -> bool {
    toolchain_home().join("zig-0.17.1/zig").is_file() && toolchain_home().join("zls-0.17.1/zls").is_file()
}

/// Pasta temporária apagada no fim do teste.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("anvil-zig-uso-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Self(dir)
    }

    fn project(tag: &str) -> Self {
        Self::new(tag, &[("build.zig", BUILD), ("src/main.zig", MAIN), ("src/util.zig", UTIL), ("src/orfao.zig", ORFAO)])
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Mcp {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_anvil-zig"))
            .arg("mcp")
            .env("ANVIL_ZIG_HOME", toolchain_home())
            .env("ANVIL_ZIG_CACHE_DIR", std::env::temp_dir().join("anvil-zig-test-xdg/anvil-zig"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout, id: 0 }
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn start_call(&mut self, name: &str, args: Value) -> u64 {
        self.id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": self.id, "method": "tools/call", "params": {"name": name, "arguments": args}}));
        self.id
    }

    /// `(isError, texto)` da ferramenta.
    fn call(&mut self, name: &str, args: Value) -> (bool, String) {
        self.start_call(name, args);
        let r = self.recv();
        let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
        (r["result"]["isError"].as_bool().unwrap(), text)
    }

    fn json(&mut self, name: &str, args: Value) -> Value {
        let (_, text) = self.call(name, args);
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"))
    }
}

#[test]
fn arquivo_fora_do_build_avisa_que_nao_foi_verificado() {
    if !available() {
        return;
    }
    let p = Dir::project("orfao");
    let mut m = Mcp::start();
    let warning = |v: Value| v["warning"].as_str().unwrap_or_default().to_string();
    let w = warning(m.json("zig_build", json!({"file": p.path("src/orfao.zig")})));
    assert!(w.contains("não foi verificado"), "{w}");
    // main.zig é compilado, mas o passo test só tem o módulo util.
    for f in ["src/orfao.zig", "src/main.zig"] {
        let w = warning(m.json("zig_test", json!({"file": p.path(f)})));
        assert!(w.contains("não rodaram"), "{f}: {w}");
    }
    // Vale também com tudo no cache.
    for f in ["src/main.zig", "src/util.zig", "build.zig", "."] {
        let v = m.json("zig_build", json!({"file": p.path(f)}));
        assert!(v.get("warning").is_none(), "{f}: {v}");
    }
}

#[test]
fn opcoes_filtro_e_saida_dos_testes() {
    if !available() {
        return;
    }
    let p = Dir::project("opcoes");
    let mut m = Mcp::start();
    let v = m.json("zig_run", json!({"file": p.path("."), "options": ["nome=ana"], "bin": null, "stdin": null}));
    assert_eq!(v["stderr"], "ana 5\n", "{v}");
    let v = m.json("zig_test", json!({"file": p.path("."), "filter": "soma"}));
    assert_eq!(v["output"], "VALOR=5", "{v}");
    let v = m.json("zig_test", json!({"file": p.path("."), "filter": "nada"}));
    assert!(v["warning"].as_str().unwrap().contains("filtro"), "{v}");

    let solto = p.path("src/util.zig");
    let v = m.json("zig_test", json!({"file": solto, "single": true, "filter": "soma"}));
    assert_eq!(v["output"], "VALOR=5", "{v}");
    for bad in [json!({"optimize": "-x"}), json!({"options": ["--x"]}), json!({"target": "--x"}), json!({"step": "--x"})] {
        let mut args = bad.clone();
        args["file"] = p.path(".").into();
        let (err, text) = m.call("zig_build", args);
        assert!(err && text.contains("inválid"), "{bad}: {text}");
    }
}

#[test]
fn muitos_erros_tem_teto_e_comecam_do_inicio() {
    if !available() {
        return;
    }
    let body: String = (0..1500).map(|i| format!("    const a{i}: u8 = 300;\n")).collect();
    let p = Dir::new("muitos", &[("a.zig", &format!("pub fn main() void {{\n{body}}}\n"))]);
    let mut m = Mcp::start();
    let v = m.json("zig_build", json!({"file": p.path("a.zig")}));
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 50);
    // O Zig ainda soma um erro de análise aos 1500 de constante sem uso.
    assert!(v["omitted"].as_u64().unwrap() >= 1450, "{}", v["omitted"]);
    assert_eq!(v["diagnostics"][0]["line"], 2);
}

#[test]
fn simbolos_atravessam_modulos_e_rename_mantem_o_projeto_compilando() {
    if !available() {
        return;
    }
    let p = Dir::project("simbolos");
    let mut m = Mcp::start();
    let (main, util) = (p.path("src/main.zig"), p.path("src/util.zig"));
    let column = MAIN.lines().nth(3).unwrap().find("soma(").unwrap() + 1;
    let at = json!({"file": main, "line": 4, "column": column});

    let (_, hover) = m.call("zig_hover", at.clone());
    assert!(hover.contains("Soma dois números."), "{hover}");
    let def = m.json("zig_definition", at.clone());
    assert!(def["file"].as_str().unwrap().ends_with("src/util.zig") && def["line"] == 3, "{def}");
    let (_, members) = m.call("zig_members", json!({"type": "util.Ponto", "file": main}));
    assert!(members.contains("x: i32"), "{members}");

    // Pedido na declaração: o uso em main.zig não pode ficar de fora.
    let from_decl = json!({"file": util, "line": 3, "column": 8});
    let refs = m.json("zig_references", from_decl.clone());
    assert_eq!(refs["references"].as_array().unwrap().len(), 3, "{refs}");
    assert!(refs.get("unverified").is_none(), "{refs}");

    let mut args = from_decl;
    args["new_name"] = "somar".into();
    let dry = m.json("zig_rename", args.clone());
    assert_eq!(dry["applied"], false);
    assert_eq!(fs::read_to_string(&main).unwrap(), MAIN);
    args["apply"] = true.into();
    assert_eq!(m.json("zig_rename", args.clone())["applied"], true);
    assert_eq!(fs::read_to_string(&main).unwrap(), MAIN.replace("soma(", "somar("));
    // O texto "soma" do nome do teste continua como estava.
    assert!(fs::read_to_string(&util).unwrap().contains("test \"soma\""));
    let (err, text) = m.call("zig_test", json!({"file": p.path(".")}));
    assert!(!err, "{text}");

    args["new_name"] = "fn".into();
    assert!(m.call("zig_rename", args).0);
    let print = json!({"file": main, "line": 4, "column": 15, "new_name": "x", "apply": true});
    let (err, text) = m.call("zig_rename", print);
    assert!(err && text.contains("fora do projeto"), "{text}");
}

#[test]
fn rename_com_build_zig_quebrado_nao_grava_troca_parcial() {
    if !available() {
        return;
    }
    let p = Dir::project("rename-build");
    fs::write(p.0.join("build.zig"), format!("{BUILD}comptime {{ @compileError(\"x\"); }}\n")).unwrap();
    let mut m = Mcp::start();
    let mut args = json!({"file": p.path("src/util.zig"), "line": 3, "column": 8, "new_name": "somar"});
    let refs = m.json("zig_references", json!({"file": p.path("src/util.zig"), "line": 3, "column": 8}));
    assert!(refs["warning"].as_str().unwrap().contains("build.zig"), "{refs}");
    let dry = m.json("zig_rename", args.clone());
    assert!(dry["warning"].as_str().unwrap().contains("build.zig"), "{dry}");
    args["apply"] = true.into();
    let (err, text) = m.call("zig_rename", args);
    assert!(err && text.contains("Nada foi alterado"), "{text}");
    assert_eq!(fs::read_to_string(p.path("src/util.zig")).unwrap(), UTIL);
    assert_eq!(fs::read_to_string(p.path("src/main.zig")).unwrap(), MAIN);
}

#[test]
fn rename_recusa_nome_que_colide_ou_sombreia() {
    if !available() {
        return;
    }
    let src = "fn um() u8 {\n    const local: u8 = 1;\n    return local;\n}\nfn dois() u8 {\n    return um();\n}\npub fn main() void {\n    _ = dois();\n}\n";
    let p = Dir::new("colide", &[("a.zig", src)]);
    let file = p.path("a.zig");
    let mut m = Mcp::start();
    // Mesmo nome no arquivo, e função que passaria a ser sombreada por um local.
    for (line, new) in [(1, "dois"), (5, "local")] {
        let mut args = json!({"file": file, "line": line, "column": 4, "new_name": new});
        let dry = m.json("zig_rename", args.clone());
        assert!(dry["warning"].as_str().unwrap().contains(new), "{dry}");
        args["apply"] = true.into();
        let (err, text) = m.call("zig_rename", args);
        assert!(err && text.contains("Nada foi alterado"), "{text}");
        assert_eq!(fs::read_to_string(&file).unwrap(), src);
    }
    let v = m.json("zig_rename", json!({"file": file, "line": 1, "column": 4, "new_name": "tres", "apply": true}));
    assert!(v["applied"] == true && v.get("warning").is_none(), "{v}");
    assert_eq!(fs::read_to_string(&file).unwrap(), src.replace("um()", "tres()"));
}

#[test]
fn ping_e_cancelamento_durante_uma_execucao() {
    if !available() {
        return;
    }
    let p = Dir::new("cancela", &[("a.zig", "pub fn main() void {\n    while (true) {}\n}\n")]);
    let mut m = Mcp::start();
    let begin = Instant::now();
    let id = m.start_call("zig_run", json!({"file": p.path("a.zig"), "timeout_ms": 300_000}));
    m.send(json!({"jsonrpc": "2.0", "id": "p1", "method": "ping"}));
    assert_eq!(m.recv()["id"], "p1");
    m.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}));
    // Cancelada não responde: a próxima resposta já é a do pedido seguinte.
    m.start_call("zig_cards", json!({"term": "fs-cwd"}));
    assert_eq!(m.recv()["id"], id + 1);

    // Cliente que some no meio de uma execução: o servidor encerra logo.
    m.start_call("zig_run", json!({"file": p.path("a.zig"), "timeout_ms": 300_000}));
    let Mcp { child, stdin, stdout, .. } = &mut m;
    drop(std::mem::replace(stdin, spare_stdin()));
    drop(std::mem::replace(stdout, BufReader::new(spare_stdout())));
    while child.try_wait().unwrap().is_none() {
        assert!(begin.elapsed() < Duration::from_secs(120), "o servidor não encerrou");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn spare() -> Child {
    Command::new("true").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap()
}

fn spare_stdin() -> ChildStdin {
    let mut c = spare();
    let s = c.stdin.take().unwrap();
    c.wait().unwrap();
    s
}

fn spare_stdout() -> ChildStdout {
    let mut c = spare();
    let s = c.stdout.take().unwrap();
    c.wait().unwrap();
    s
}

#[test]
fn processo_deixado_em_segundo_plano_morre_com_o_programa() {
    if !available() {
        return;
    }
    let p = Dir::new("filho", &[("a.zig", r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const c = try std.process.spawn(init.io, .{ .argv = &.{ "sleep", "300" } });
    std.debug.print("{d}", .{c.id.?});
}
"#)]);
    let v = Mcp::start().json("zig_run", json!({"file": p.path("a.zig")}));
    assert_eq!(v["exit_code"], 0, "{v}");
    let pid = v["stderr"].as_str().unwrap();
    let alive = || {
        let stat = fs::read_to_string(Path::new("/proc").join(pid).join("stat")).unwrap_or_default();
        !stat.is_empty() && !stat.contains(") Z ")
    };
    let limit = Instant::now() + Duration::from_secs(5);
    while alive() {
        assert!(Instant::now() < limit, "o processo {pid} continua vivo");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn scan_acusa_build_zig_antigo_e_poupa_o_novo() {
    if !available() {
        return;
    }
    let old = r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{ .name = "app", .root_source_file = .{ .path = "main.zig" } });
    exe.linkSystemLibrary("m");
    exe.addIncludePath(b.path("inc"));
    exe.setBuildMode(.Debug);
    var l = std.ArrayList(u8){};
    _ = &l;
}
"#;
    let p = Dir::project("scan");
    let q = Dir::new("scan-velho", &[("build.zig", old)]);
    let mut m = Mcp::start();
    let v = m.json("zig_scan", json!({"file": q.path("build.zig")}));
    let found: Vec<_> = v["findings"].as_array().unwrap().iter()
        .map(|f| (f["line"].as_u64().unwrap(), f["card"].as_str().unwrap_or_default())).collect();
    assert_eq!(found, [
        (3, "build-root-module"), (3, "build-lazy-path"), (4, "build-link"), (5, "build-link"),
        (6, "build-root-module"), (7, "arraylist"),
    ], "{v}");
    let v = m.json("zig_scan", json!({"file": p.path(".")}));
    assert_eq!(v["findings"], json!([]));
    let v = m.json("zig_search", json!({"name": "Timer"}));
    assert_eq!(v["cards"][0]["id"], "time-timer", "{v}");
}

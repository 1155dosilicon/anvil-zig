//! Execução do compilador Zig: build, test, fmt e run.
//!
//! Modo projeto: quando o caminho é a pasta do projeto, o `build.zig` ou um
//! `.zig` dentro de um projeto (acha o `build.zig` subindo as pastas), usa
//! `zig build`, `zig build test` e `zig build run` na pasta do projeto, com
//! cache e prefixo fora dela (nada é criado na pasta do projeto). O JSON
//! ganha o campo `project`. Fora de projeto (ou com `single`), o arquivo é
//! compilado solto, como sempre.
//!
//! A lógica fica em `execute`, `fmt` e `run_exe`, reutilizada também pelo
//! servidor MCP; `run`/`run_fmt` são os wrappers do CLI. O cache local e
//! global ficam em `crate::cache` (persistente, compartilhado).

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::cache;
use crate::diagnostics::{self, Diagnostic};
use crate::project;
use crate::toolchain::Toolchain;

/// Limite padrão de compilação com o cache global **pronto** (marcador
/// existe): 120 s. A std já está compilada, então o build é rápido.
pub const DEFAULT_BUILD_TIMEOUT_MS: u64 = 120_000;
/// Limite padrão na **primeira vez** (cache global vazio, sem marcador): a
/// compilação da std pode levar alguns minutos, então o padrão sobe para 600 s.
pub const FIRST_BUILD_TIMEOUT_MS: u64 = 600_000;
/// Maior limite aceito para build/test quando o chamador o informa.
pub const MAX_BUILD_TIMEOUT_MS: u64 = 600_000;

/// Limite padrão de compilação conforme o cache global está pronto (puro,
/// testável sem compilar): 120000 ms com marcador, 600000 ms na primeira vez.
pub fn default_build_timeout_ms(ready: bool) -> u64 {
    if ready {
        DEFAULT_BUILD_TIMEOUT_MS
    } else {
        FIRST_BUILD_TIMEOUT_MS
    }
}

/// Limite efetivo de compilação (puro, testável): o limite passado pelo
/// chamador (`Some`) vale sempre como foi passado; sem ele (`None`), usa o
/// padrão adaptativo conforme o cache está pronto.
pub fn build_timeout_ms(passed: Option<u64>, ready: bool) -> u64 {
    passed.unwrap_or_else(|| default_build_timeout_ms(ready))
}

/// Mensagem do diagnóstico de tempo limite (puro, testável). Quando o cache
/// ainda não está pronto, avisa que é a primeira compilação com cache vazio
/// e que ela pode levar alguns minutos.
fn timeout_message(timeout_ms: u64, ready: bool) -> String {
    let mut m = format!("tempo limite de {timeout_ms} ms estourado; processos encerrados");
    if !ready {
        m.push_str("; primeira compilação com cache vazio: pode levar alguns minutos");
    }
    m
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Build,
    Test,
}

impl Mode {
    /// Subcomando do modo arquivo solto.
    fn zig_subcommand(self) -> &'static str {
        match self {
            Mode::Build => "build-exe",
            Mode::Test => "test",
        }
    }

    /// Passo do `zig build` no modo projeto (`Build` usa o passo padrão).
    fn build_step(self) -> Option<&'static str> {
        match self {
            Mode::Build => None,
            Mode::Test => Some("test"),
        }
    }

    fn success_message(self) -> &'static str {
        match self {
            Mode::Build => "Compilação concluída.",
            Mode::Test => "Todos os testes passaram.",
        }
    }
}

/// Opções de build/test: forçar arquivo solto e limite de tempo.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// `true` compila o arquivo solto mesmo dentro de um projeto.
    pub single: bool,
    /// Limite da compilação informado pelo chamador. `None` = não informado:
    /// usa o padrão adaptativo (120000 ms com cache pronto, 600000 ms na
    /// primeira vez). `Some` vale sempre como foi passado.
    pub timeout: Option<Duration>,
}

impl Default for Options {
    fn default() -> Self {
        Self { single: false, timeout: None }
    }
}

/// Erros que impedem a execução (antes ou durante a chamada do Zig).
#[derive(Debug)]
pub enum RunError {
    /// O argumento não aponta para um arquivo/projeto existente.
    FileNotFound(String),
    /// Falha de I/O (diretório temporário, spawn do Zig, etc.).
    Io(String),
}

/// Resultado de uma execução do Zig, sem efeitos de saída.
#[derive(Debug)]
pub struct RunOutcome {
    pub success: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub stderr: String,
    /// Pasta do projeto no modo projeto; `None` no modo arquivo solto.
    pub project: Option<PathBuf>,
}

/// Resultado do `zig fmt` sobre um arquivo (formatação no lugar).
#[derive(Debug)]
pub struct FmtOutcome {
    pub success: bool,
    /// O Zig reescreveu o arquivo (listou-o no stdout).
    pub changed: bool,
    pub diagnostics: Vec<Diagnostic>,
}

/// Saída capturada da execução do binário compilado.
#[derive(Debug)]
pub struct ExecReport {
    /// Código de saída; `None` se morto por sinal ou pelo tempo limite.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Resultado de compilar-e-rodar: ou a compilação falhou (diagnósticos),
/// ou o programa rodou (saída capturada).
#[derive(Debug)]
pub enum RunExeOutcome {
    CompileFailed(RunOutcome),
    Executed {
        report: ExecReport,
        project: Option<PathBuf>,
    },
}

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Alvo resolvido: arquivo solto ou pasta de projeto.
enum Target {
    File(PathBuf),
    Project(PathBuf),
}

/// Resolve o argumento em arquivo solto ou projeto. A pasta precisa conter
/// `build.zig`; um arquivo dentro de projeto sobe até achá-lo, a menos que
/// `single` force o modo solto.
fn resolve_target(arg: &str, single: bool) -> Result<Target, RunError> {
    let path =
        std::fs::canonicalize(arg).map_err(|_| RunError::FileNotFound(arg.to_string()))?;
    if path.is_dir() {
        return match project::find_project(&path) {
            Some(p) => Ok(Target::Project(p)),
            None => Err(RunError::FileNotFound(arg.to_string())),
        };
    }
    if !path.is_file() {
        return Err(RunError::FileNotFound(arg.to_string()));
    }
    if !single {
        if let Some(p) = project::find_project(&path) {
            return Ok(Target::Project(p));
        }
    }
    Ok(Target::File(path))
}

/// Diretório temporário único para binário e saídas, para não deixar
/// artefatos no projeto do usuário.
fn temp_workdir() -> Result<PathBuf, RunError> {
    let work = std::env::temp_dir().join(format!(
        "anvil-zig-run-{}-{}",
        std::process::id(),
        RUN_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&work).map_err(|e| {
        RunError::Io(format!("Falha ao criar diretório temporário {}: {e}", work.display()))
    })?;
    Ok(work)
}

/// O Zig reporta caminhos relativos ao cwd da execução; tornamos absolutos
/// (nos diagnósticos e em suas notas) para o JSON ser estável.
fn absolutize(diags: &mut [Diagnostic], base: &Path) {
    for d in diags {
        let p = Path::new(&d.file);
        if p.is_relative() {
            d.file = base.join(p).display().to_string();
        }
        for n in &mut d.notes {
            let np = Path::new(&n.file);
            if np.is_relative() {
                n.file = base.join(np).display().to_string();
            }
        }
    }
}

/// Mata a árvore inteira de processos: o filho foi criado com
/// `process_group(0)`, então o pgid dele é o próprio pid e `kill -KILL
/// -pgid` alcança zig, filhos e netos (o binário de teste é neto do zig).
fn kill_tree(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg(format!("-{pid}"))
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Vigia destacado: se o anvil-zig morrer (inclusive por SIGKILL, que não
/// pode ser capturado), mata o grupo de processos do filho e apaga a pasta
/// temporária. Fica em outra sessão (`process_group(0)`), então sobrevive à
/// morte do pai; ao fim normal da invocação é dispensado por `dismiss`.
/// Só age quando o pai some — durante a operação normal fica apenas esperando.
fn spawn_watchdog(child_pid: u32, work: &Path) -> Option<Child> {
    let parent = std::process::id();
    let script = format!(
        "while kill -0 {parent} 2>/dev/null; do sleep 0.05; done; \
         if kill -0 {child} 2>/dev/null; then kill -KILL -{child} 2>/dev/null; fi; \
         rm -rf '{work}' 2>/dev/null",
        parent = parent,
        child = child_pid,
        work = work.display()
    );
    Command::new("sh")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()
}

/// Encerra o vigia ao fim normal da invocação, para que ele não mate um
/// grupo de processos cujo pid já tenha sido reaproveitado.
fn dismiss_watchdog(watchdog: &mut Option<Child>) {
    if let Some(mut w) = watchdog.take() {
        let _ = w.kill();
        let _ = w.wait();
    }
}

/// Saída capturada de um comando zig, com estado de timeout.
struct ZigRun {
    status: Option<ExitStatus>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn read_lossy(path: &Path) -> String {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

fn io_err(e: std::io::Error) -> RunError {
    RunError::Io(format!("Falha ao executar zig: {e}"))
}

/// Código de saída real do programa no `zig build run`, que o Zig reporta
/// como `error: process exited with code N` quando o programa sai != 0.
fn parse_program_exit(stderr: &str) -> Option<i32> {
    for line in stderr.lines() {
        if let Some(rest) = line.trim().strip_prefix("error: process exited with code ") {
            if let Ok(n) = rest.trim().parse::<i32>() {
                return Some(n);
            }
        }
    }
    None
}

/// Extrai o nome do teste da mensagem de um diagnóstico de teste.
fn test_name_from_message(msg: &str) -> Option<&str> {
    let rest = msg.strip_prefix("teste '")?;
    if let Some(name) = rest
        .strip_suffix("' falhou")
        .or_else(|| rest.strip_suffix("' vazou memória"))
        .or_else(|| rest.strip_suffix("' registrou erro no log"))
    {
        return Some(name);
    }
    if let Some((name, _)) = rest.rsplit_once("' derrubou o processo: ") {
        return Some(name);
    }
    if let Some((name, _)) = rest.rsplit_once("' falhou: ") {
        return Some(name);
    }
    None
}

/// Quando o diagnóstico de teste aponta para a toolchain, para o fallback
/// (`build.zig`) ou para um caminho que não existe no disco (ex.: stack trace
/// cortado pelo Zig no meio do caminho), localiza a declaração `test "..."`
/// no fonte do projeto e aponta o diagnóstico para o código do usuário.
fn relocate_std_test_frames(diags: &mut [Diagnostic], project: &Path, tc_root: &str) {
    let fallback = project.join("build.zig").display().to_string();
    for d in diags.iter_mut() {
        let needs_relocate =
            d.file.starts_with(tc_root) || d.file == fallback || !Path::new(&d.file).is_file();
        if !needs_relocate {
            continue;
        }
        let Some(name) = test_name_from_message(&d.message) else {
            continue;
        };
        let label = diagnostics::test_label(name);
        if let Some((file, line)) = find_test_decl(project, label) {
            d.file = file;
            d.line = line;
            d.column = 1;
        }
    }
}

/// Procura `test "<label>"` nos `.zig` do projeto (sem entrar em caches).
fn find_test_decl(project: &Path, label: &str) -> Option<(String, u32)> {
    if label.is_empty() {
        return None;
    }
    let mut stack = vec![project.to_path_buf()];
    let mut visited = 0;
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).ok()?.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with('.') || n == "zig-out" {
                    continue;
                }
                stack.push(p);
            } else if p.extension().map(|x| x == "zig").unwrap_or(false) {
                visited += 1;
                if visited > 500 {
                    return None;
                }
                if let Ok(content) = std::fs::read_to_string(&p) {
                    if let Some(line) = diagnostics::find_test_line(&content, label) {
                        return Some((p.display().to_string(), line));
                    }
                }
            }
        }
    }
    None
}

/// Roda um comando zig com stdout/stderr em arquivos (sem deadlock de pipe),
/// em grupo de processos próprio, e mata a árvore se o tempo limite estourar.
fn run_zig_captured(cmd: &mut Command, work: &Path, timeout: Duration) -> Result<ZigRun, RunError> {
    let out_path = work.join("zig-stdout");
    let err_path = work.join("zig-stderr");
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(&out_path).map_err(io_err)?))
        .stderr(Stdio::from(std::fs::File::create(&err_path).map_err(io_err)?))
        .process_group(0)
        .spawn()
        .map_err(io_err)?;
    let mut watchdog = spawn_watchdog(child.id(), work);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().map_err(io_err)? {
            Some(s) => break Some(s),
            None => {
                if Instant::now() >= deadline {
                    kill_tree(&mut child);
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    dismiss_watchdog(&mut watchdog);
    Ok(ZigRun {
        status,
        stdout: read_lossy(&out_path),
        stderr: read_lossy(&err_path),
        timed_out,
    })
}

/// Converte a saída do Zig em `RunOutcome` (diagnósticos estruturados),
/// com caminhos absolutos e tratamento de tempo limite.
fn outcome_from_output(
    zr: ZigRun,
    mode: Mode,
    tc: &Toolchain,
    base: &Path,
    fallback: &Path,
    project: Option<PathBuf>,
    timeout: Duration,
    ready: bool,
) -> RunOutcome {
    if zr.timed_out {
        return RunOutcome {
            success: false,
            diagnostics: vec![Diagnostic {
                file: fallback.display().to_string(),
                line: 1,
                column: 1,
                message: timeout_message(timeout.as_millis() as u64, ready),
                detail: None,
                notes: Vec::new(),
            }],
            stderr: zr.stderr,
            project,
        };
    }
    if zr.status.map(|s| s.success()).unwrap_or(false) {
        return RunOutcome {
            success: true,
            diagnostics: Vec::new(),
            stderr: zr.stderr,
            project,
        };
    }

    let mut diags = diagnostics::parse_compile_errors(&zr.stderr);
    let test_start = diags.len();
    let mut single_source = String::new();
    if mode == Mode::Test {
        let tc_root = tc.root.display().to_string();
        if project.is_some() {
            diags.extend(diagnostics::parse_build_test_failures(
                &zr.stderr,
                &fallback.display().to_string(),
                &tc_root,
            ));
        } else {
            single_source = std::fs::read_to_string(fallback).unwrap_or_default();
            diags.extend(diagnostics::parse_test_failures(
                &zr.stderr,
                &fallback.display().to_string(),
                &single_source,
                &tc_root,
            ));
        }
    }
    absolutize(&mut diags, base);
    if mode == Mode::Test {
        let tc_root = tc.root.display().to_string();
        if let Some(proj) = &project {
            relocate_std_test_frames(&mut diags[test_start..], proj, &tc_root);
        } else if !single_source.is_empty() {
            let fb = fallback.display().to_string();
            for d in &mut diags[test_start..] {
                if d.file.starts_with(&tc_root) || !Path::new(&d.file).is_file() {
                    if let Some(name) = test_name_from_message(&d.message) {
                        if let Some(line) =
                            diagnostics::find_test_line(&single_source, diagnostics::test_label(name))
                        {
                            d.file = fb.clone();
                            d.line = line;
                            d.column = 1;
                        }
                    }
                }
            }
        }
    }
    if diags.is_empty() {
        diags.push(Diagnostic {
            file: fallback.display().to_string(),
            line: 1,
            column: 1,
            message: format!(
                "zig saiu com {}",
                zr.status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "sinal".to_string())
            ),
            detail: None,
            notes: Vec::new(),
        });
    }
    RunOutcome {
        success: false,
        diagnostics: diags,
        stderr: zr.stderr,
        project,
    }
}

/// Acrescenta cache local/global persistente e o grupo de processos ao
/// comando zig. O cache global vai por env (como nas fichas), o local por
/// `--cache-dir`; ambos ficam fora da pasta do projeto.
fn add_cache(cmd: &mut Command, local: &Path, global: &Path) {
    cmd.env("ZIG_GLOBAL_CACHE_DIR", global)
        .arg("--cache-dir")
        .arg(local);
}

/// Executa o Zig sobre o alvo (arquivo solto ou projeto) e devolve os
/// diagnósticos estruturados. Não imprime nada nem define código de saída.
pub fn execute(mode: Mode, tc: &Toolchain, arg: &str, opts: Options) -> Result<RunOutcome, RunError> {
    let target = resolve_target(arg, opts.single)?;
    let work = temp_workdir()?;
    let result = execute_inner(mode, tc, &target, &work, opts.timeout);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn execute_inner(
    mode: Mode,
    tc: &Toolchain,
    target: &Target,
    work: &Path,
    timeout: Option<Duration>,
) -> Result<RunOutcome, RunError> {
    let (local, global) =
        cache::ensure().map_err(|e| RunError::Io(format!("Falha ao criar cache: {e}")))?;
    let kind = target_kind(target);
    let version = tc.zig_version();
    let ready = cache::is_ready(&global, &version, kind);
    let timeout = Duration::from_millis(build_timeout_ms(
        timeout.map(|d| d.as_millis() as u64),
        ready,
    ));
    let (mut cmd, base, fallback, project) = match target {
        Target::File(file) => {
            let base = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            let mut cmd = Command::new(&tc.zig);
            cmd.arg(mode.zig_subcommand())
                .arg(file)
                .args(["--color", "off"])
                // -femit-bin tem valor opcional: precisa da forma anexada com '='.
                .arg(format!("-femit-bin={}", work.join("out").display()))
                .current_dir(&base);
            add_cache(&mut cmd, &local, &global);
            (cmd, base, file.clone(), None)
        }
        Target::Project(proj) => {
            let mut cmd = Command::new(&tc.zig);
            cmd.arg("build");
            if let Some(step) = mode.build_step() {
                cmd.arg(step);
            }
            cmd.args(["--color", "off"])
                .arg("--prefix")
                .arg(work.join("out"))
                .current_dir(proj);
            // No modo test, cache local fresco por invocação: o binário de
            // teste é sempre recompilado com o fonte atual, garantindo o
            // frame do usuário no stack trace (o global quente mantém rápido).
            let local_cache =
                if matches!(mode, Mode::Test) { work.join("local-cache") } else { local.clone() };
            add_cache(&mut cmd, &local_cache, &global);
            (cmd, proj.clone(), proj.join("build.zig"), Some(proj.clone()))
        }
    };
    let zr = run_zig_captured(&mut cmd, work, timeout)?;
    let outcome = outcome_from_output(zr, mode, tc, &base, &fallback, project, timeout, ready);
    // Compilação com sucesso: marca o cache global como pronto para este
    // modo/versão, para as próximas usarem o limite padrão menor.
    if outcome.success {
        cache::mark_ready(&global, &version, kind);
    }
    Ok(outcome)
}

/// Modo do alvo para o marcador de cache: arquivo solto (`file`) ou projeto
/// (`project`).
fn target_kind(target: &Target) -> &'static str {
    match target {
        Target::File(_) => "file",
        Target::Project(_) => "project",
    }
}

/// Formata `file_arg` no lugar com `zig fmt`. Erros de sintaxe viram
/// diagnósticos; o stdout do Zig lista os arquivos reescritos.
pub fn fmt(tc: &Toolchain, file_arg: &str) -> Result<FmtOutcome, RunError> {
    let file = std::fs::canonicalize(file_arg)
        .ok()
        .filter(|p| p.is_file())
        .ok_or_else(|| RunError::FileNotFound(file_arg.to_string()))?;
    let output = Command::new(&tc.zig)
        .arg("fmt")
        .args(["--color", "off"])
        .arg(&file)
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .output()
        .map_err(|e| RunError::Io(format!("Falha ao executar {}: {e}", tc.zig.display())))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if output.status.success() {
        let changed = !String::from_utf8_lossy(&output.stdout).trim().is_empty();
        return Ok(FmtOutcome { success: true, changed, diagnostics: Vec::new() });
    }

    let mut diags = diagnostics::parse_compile_errors(&stderr);
    absolutize(&mut diags, file.parent().unwrap_or(Path::new(".")));
    if diags.is_empty() {
        diags.push(Diagnostic {
            file: file.display().to_string(),
            line: 1,
            column: 1,
            message: format!("zig saiu com {}", output.status),
            detail: None,
            notes: Vec::new(),
        });
    }
    Ok(FmtOutcome { success: false, changed: false, diagnostics: diags })
}

/// Roda o binário com stdout/stderr redirecionados a arquivos temporários
/// (evita deadlock de pipe cheio) e espera com tempo limite, matando a
/// árvore inteira de processos se ele estourar o prazo.
fn exec_with_timeout(
    bin: &Path,
    cwd: &Path,
    timeout: Duration,
    work: &Path,
) -> Result<ExecReport, RunError> {
    let out_path = work.join("run-stdout");
    let err_path = work.join("run-stderr");
    let mut child = Command::new(bin)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(&out_path).map_err(io_err)?))
        .stderr(Stdio::from(std::fs::File::create(&err_path).map_err(io_err)?))
        .process_group(0)
        .spawn()
        .map_err(io_err)?;
    let mut watchdog = spawn_watchdog(child.id(), work);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().map_err(io_err)? {
            Some(status) => break Some(status),
            None => {
                if Instant::now() >= deadline {
                    kill_tree(&mut child);
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    dismiss_watchdog(&mut watchdog);
    Ok(ExecReport {
        exit_code: status.and_then(|s| s.code()),
        stdout: read_lossy(&out_path),
        stderr: read_lossy(&err_path),
        timed_out,
    })
}

/// Compila o alvo e, se a compilação passar, roda com tempo limite e saída
/// capturada. No modo arquivo solto o limite vale para a execução do
/// programa (a compilação usa o limite de 120 s). No modo projeto, compila
/// com `zig build` (120 s) e roda com `zig build run` (limite de execução).
pub fn run_exe(
    tc: &Toolchain,
    arg: &str,
    timeout: Duration,
    single: bool,
) -> Result<RunExeOutcome, RunError> {
    let target = resolve_target(arg, single)?;
    let work = temp_workdir()?;
    let result = run_exe_inner(tc, &target, &work, timeout);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn run_exe_inner(
    tc: &Toolchain,
    target: &Target,
    work: &Path,
    timeout: Duration,
) -> Result<RunExeOutcome, RunError> {
    let (local, global) =
        cache::ensure().map_err(|e| RunError::Io(format!("Falha ao criar cache: {e}")))?;
    // A compilação do zig_run segue o mesmo padrão adaptativo do build/test:
    // 120000 ms com cache pronto, 600000 ms na primeira vez. O limite de
    // execução do programa (`timeout`) é o do chamador e não se mistura.
    let kind = target_kind(target);
    let version = tc.zig_version();
    let ready = cache::is_ready(&global, &version, kind);
    let compile_timeout = Duration::from_millis(default_build_timeout_ms(ready));
    match target {
        Target::File(file) => {
            let base = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            let mut cmd = Command::new(&tc.zig);
            cmd.arg("build-exe")
                .arg(file)
                .args(["--color", "off"])
                .arg(format!("-femit-bin={}", work.join("out").display()))
                .current_dir(&base);
            add_cache(&mut cmd, &local, &global);
            let zr = run_zig_captured(&mut cmd, work, compile_timeout)?;
            if zr.timed_out || !zr.status.map(|s| s.success()).unwrap_or(false) {
                return Ok(RunExeOutcome::CompileFailed(outcome_from_output(
                    zr,
                    Mode::Build,
                    tc,
                    &base,
                    file,
                    None,
                    compile_timeout,
                    ready,
                )));
            }
            cache::mark_ready(&global, &version, kind);
            let report = exec_with_timeout(&work.join("out"), &base, timeout, work)?;
            Ok(RunExeOutcome::Executed { report, project: None })
        }
        Target::Project(proj) => {
            let fallback = proj.join("build.zig");
            // 1) compila com o limite de compilação adaptativo (120/600 s).
            let mut build_cmd = Command::new(&tc.zig);
            build_cmd
                .arg("build")
                .args(["--color", "off"])
                .arg("--prefix")
                .arg(work.join("out"))
                .current_dir(proj);
            add_cache(&mut build_cmd, &local, &global);
            let zr = run_zig_captured(&mut build_cmd, work, compile_timeout)?;
            if zr.timed_out || !zr.status.map(|s| s.success()).unwrap_or(false) {
                return Ok(RunExeOutcome::CompileFailed(outcome_from_output(
                    zr,
                    Mode::Build,
                    tc,
                    proj,
                    &fallback,
                    Some(proj.clone()),
                    compile_timeout,
                    ready,
                )));
            }
            cache::mark_ready(&global, &version, kind);
            // 2) roda com o limite de execução (cache quente: compilação ~0,5 s).
            let mut run_cmd = Command::new(&tc.zig);
            run_cmd
                .args(["build", "run"])
                .args(["--color", "off"])
                .arg("--prefix")
                .arg(work.join("out"))
                .current_dir(proj);
            add_cache(&mut run_cmd, &local, &global);
            let zr = run_zig_captured(&mut run_cmd, work, timeout)?;
            // `zig build run` sai 1 quando o programa falha; o código real do
            // programa aparece em "error: process exited with code N".
            let exit_code = parse_program_exit(&zr.stderr).or_else(|| zr.status.and_then(|s| s.code()));
            Ok(RunExeOutcome::Executed {
                report: ExecReport {
                    exit_code,
                    stdout: zr.stdout,
                    stderr: zr.stderr,
                    timed_out: zr.timed_out,
                },
                project: Some(proj.clone()),
            })
        }
    }
}

/// Ponto de entrada do comando `fmt` no CLI: formata no lugar e imprime
/// o JSON `{"changed", "diagnostics"}` em stdout.
pub fn run_fmt(file_arg: &str) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    let outcome = match fmt(&tc, file_arg) {
        Ok(outcome) => outcome,
        Err(RunError::FileNotFound(arg)) => {
            eprintln!("Arquivo não encontrado: {arg}");
            return ExitCode::from(2);
        }
        Err(RunError::Io(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    let payload = serde_json::json!({
        "changed": outcome.changed,
        "diagnostics": outcome.diagnostics,
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("Falha ao serializar diagnósticos: {e}");
            return ExitCode::FAILURE;
        }
    }
    if outcome.success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Ponto de entrada dos comandos `build` e `test` no CLI.
pub fn run(mode: Mode, arg: &str, opts: Options) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };

    let outcome = match execute(mode, &tc, arg, opts) {
        Ok(outcome) => outcome,
        Err(RunError::FileNotFound(arg)) => {
            eprintln!("Arquivo não encontrado: {arg}");
            return ExitCode::from(2);
        }
        Err(RunError::Io(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    if outcome.success {
        // Progresso do Zig (ex.: "All 1 tests passed.") vai para stderr;
        // stdout fica reservado ao JSON.
        eprint!("{}", outcome.stderr);
        if let Some(proj) = &outcome.project {
            print_json(&serde_json::json!({ "project": proj, "diagnostics": [] }));
        } else {
            println!("[]");
        }
        eprintln!("{}", mode.success_message());
        return ExitCode::SUCCESS;
    }

    let cards = crate::cards::matching_cards(&outcome.diagnostics);
    let payload = if let Some(proj) = &outcome.project {
        if cards.is_empty() {
            serde_json::json!({ "project": proj, "diagnostics": outcome.diagnostics })
        } else {
            serde_json::json!({
                "project": proj,
                "diagnostics": outcome.diagnostics,
                "cards": cards,
            })
        }
    } else {
        serde_json::json!(outcome.diagnostics)
    };
    print_json(&payload);
    ExitCode::FAILURE
}

fn print_json(value: &serde_json::Value) {
    match serde_json::to_string_pretty(value) {
        Ok(json) => println!("{json}"),
        Err(e) => eprintln!("Falha ao serializar diagnósticos: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocate_std_test_frames_aponta_para_o_fonte_do_projeto() {
        let dir = std::env::temp_dir().join(format!("anvil-relocate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/main.zig"),
            "const std = @import(\"std\");\ntest \"falha-x\" {\n    try std.testing.expect(false);\n}\n",
        )
        .unwrap();
        // Frame só da std, fallback e caminho cortado inexistente no disco:
        // todos devem ser relocados para a declaração do teste (linha 2).
        let mut diags = vec![
            Diagnostic {
                file: "/tc/zig-0.17.1/lib/std/testing.zig".to_string(),
                line: 584,
                column: 14,
                message: "teste 'main.test.falha-x' falhou".to_string(),
                detail: None,
                notes: Vec::new(),
            },
            Diagnostic {
                file: dir.join("build.zig").display().to_string(),
                line: 1,
                column: 1,
                message: "teste 'main.test.falha-x' registrou erro no log".to_string(),
                detail: Some("[default] (err): ops".to_string()),
                notes: Vec::new(),
            },
            Diagnostic {
                file: dir.join("olchain/zig-0.17.1/lib/std/start.zig").display().to_string(),
                line: 248,
                column: 5,
                message: "teste 'main.test.falha-x' vazou memória".to_string(),
                detail: None,
                notes: Vec::new(),
            },
        ];
        relocate_std_test_frames(&mut diags, &dir, "/tc/zig-0.17.1");
        let main_path = dir.join("src/main.zig").display().to_string();
        for (i, d) in diags.iter().enumerate() {
            assert_eq!(d.file, main_path, "diag {i}");
            assert_eq!(d.line, 2, "diag {i}");
            assert_eq!(d.column, 1, "diag {i}");
        }
        // Frame do usuário (fora da toolchain) permanece intacto.
        let mut user = vec![Diagnostic {
            file: dir.join("src/main.zig").display().to_string(),
            line: 3,
            column: 5,
            message: "teste 'main.test.falha-x' falhou".to_string(),
            detail: None,
            notes: Vec::new(),
        }];
        relocate_std_test_frames(&mut user, &dir, "/tc/zig-0.17.1");
        assert_eq!(user[0].line, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absolutize_torna_absolutos_erros_e_notas() {
        let mut diags = vec![Diagnostic {
            file: "src/e.zig".into(),
            line: 5,
            column: 25,
            message: "erro".into(),
            detail: None,
            notes: vec![
                diagnostics::Note {
                    file: "src/e.zig".into(),
                    line: 2,
                    column: 12,
                    message: "nota relativa".into(),
                },
                diagnostics::Note {
                    file: "/opt/std.zig".into(),
                    line: 10,
                    column: 1,
                    message: "nota absoluta".into(),
                },
            ],
        }];
        absolutize(&mut diags, Path::new("/proj"));
        assert_eq!(diags[0].file, "/proj/src/e.zig");
        assert_eq!(diags[0].notes[0].file, "/proj/src/e.zig");
        assert_eq!(diags[0].notes[1].file, "/opt/std.zig");
    }

    #[test]
    fn outcome_from_output_cobre_falha_nao_reconhecida_com_diagnostico_generico() {
        use std::os::unix::process::ExitStatusExt;
        let tc = Toolchain {
            root: PathBuf::from("/opt/toolchain"),
            zig: PathBuf::from("/opt/toolchain/zig-0.17.1/zig"),
            zls: PathBuf::from("/opt/toolchain/zls-0.17.1/zls"),
        };
        let zr = ZigRun {
            status: Some(ExitStatus::from_raw(1 << 8)),
            stdout: String::new(),
            stderr: "saida desconhecida sem formato de erro nem de teste\n".into(),
            timed_out: false,
        };
        let out = outcome_from_output(
            zr,
            Mode::Test,
            &tc,
            Path::new("/proj"),
            Path::new("/proj/t.zig"),
            None,
            Duration::from_secs(10),
            true,
        );
        assert!(!out.success);
        assert_eq!(out.diagnostics.len(), 1);
        assert_eq!(out.diagnostics[0].file, "/proj/t.zig");
        assert!(out.diagnostics[0].message.contains("zig saiu com"));
    }

    #[test]
    fn limite_padrao_adaptativo_conforme_cache_pronto() {
        // Função pura: não compila nada, só decide o limite pelo marcador.
        assert_eq!(default_build_timeout_ms(true), 120_000);
        assert_eq!(default_build_timeout_ms(false), 600_000);
        assert_eq!(default_build_timeout_ms(true), DEFAULT_BUILD_TIMEOUT_MS);
        assert_eq!(default_build_timeout_ms(false), FIRST_BUILD_TIMEOUT_MS);
    }

    #[test]
    fn limite_do_chamador_sempre_vale_e_sem_ele_usa_o_adaptativo() {
        // Com timeout do chamador, vale exatamente ele (pronto ou não).
        assert_eq!(build_timeout_ms(Some(1), true), 1);
        assert_eq!(build_timeout_ms(Some(1), false), 1);
        assert_eq!(build_timeout_ms(Some(5000), false), 5000);
        assert_eq!(build_timeout_ms(Some(600_000), true), 600_000);
        // Sem timeout do chamador, usa o padrão adaptativo.
        assert_eq!(build_timeout_ms(None, true), 120_000);
        assert_eq!(build_timeout_ms(None, false), 600_000);
    }

    #[test]
    fn mensagem_de_tempo_limite_avisa_primeira_vez_so_quando_nao_pronto() {
        let pronto = timeout_message(120_000, true);
        assert!(pronto.contains("tempo limite de 120000 ms estourado"));
        assert!(!pronto.contains("primeira compilação"));

        let frio = timeout_message(600_000, false);
        assert!(frio.contains("tempo limite de 600000 ms estourado"));
        assert!(frio.contains("primeira compilação com cache vazio"));
        assert!(frio.contains("pode levar alguns minutos"));
    }
}
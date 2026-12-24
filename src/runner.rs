//! Execução do compilador Zig: build, test, fmt e run.
//!
//! Modo projeto: quando o caminho é a pasta do projeto, o `build.zig` ou um
//! `.zig` dentro de um projeto (acha o `build.zig` subindo as pastas), usa
//! `zig build` e `zig build test` na pasta do projeto, com cache e prefixo
//! fora dela (nada é criado na pasta do projeto). O JSON ganha o campo
//! `project`. No `run`/`zig_run`, após `zig build --prefix`, inspeciona
//! `<prefixo>/bin`: roda o executável único direto (ou o escolhido por `bin`),
//! caindo para `zig build run` se não houver executável instalado. Fora de
//! projeto (ou com `single`), o arquivo é compilado solto, como sempre.
//!
//! A lógica fica em `execute`, `fmt` e `run_exe`, reutilizada também pelo
//! servidor MCP; `run`, `run_fmt` e `run_cli` são os wrappers do CLI. O cache
//! local e global ficam em `crate::cache` (persistente, compartilhado).

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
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
/// Teto de saída em disco (stdout + stderr somados): 16 MiB.
pub const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
/// Teto de cada fluxo (stdout ou stderr) na resposta do `zig_run`: 32 KiB.
const MAX_STREAM_BYTES: usize = 32 * 1024;
/// Trecho inicial mantido quando um fluxo excede 32 KiB: 24 KiB.
const STREAM_HEAD_BYTES: usize = 24 * 1024;
/// Trecho final mantido quando um fluxo excede 32 KiB: 8 KiB.
const STREAM_TAIL_BYTES: usize = 8 * 1024;

const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;
/// Prazo para o programa do `run` encerrar por conta própria após o Ctrl+C
/// (salvar dados, fechar conexões) antes de ser morto.
const SIGINT_GRACE: Duration = Duration::from_secs(10);

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Pedido de cancelamento do trabalho desta thread (ver [`with_cancel`]).
    static CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Roda `f` de modo que ligar `flag`, de outra thread, encerre os processos que
/// `f` estiver esperando. Usado pelo servidor MCP (`notifications/cancelled`).
pub fn with_cancel<T>(flag: Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
    CANCEL.with(|c| *c.borrow_mut() = Some(flag));
    let out = f();
    CANCEL.with(|c| *c.borrow_mut() = None);
    out
}

/// Pediram para parar: Ctrl+C no CLI ou cancelamento no MCP.
fn stop_requested() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
        || CANCEL.with(|c| c.borrow().as_ref().is_some_and(|f| f.load(Ordering::SeqCst)))
}

extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn kill(pid: i32, sig: i32) -> i32;
}

extern "C" fn on_sigint(_sig: i32) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

fn install_sigint_handler() {
    INTERRUPTED.store(false, Ordering::SeqCst);
    unsafe {
        signal(SIGINT, on_sigint);
    }
}

/// Nome do sinal para os sinais comuns no Linux; para os outros, o número.
pub fn signal_name(sig: i32) -> String {
    match sig {
        6 => "SIGABRT".to_string(),
        11 => "SIGSEGV".to_string(),
        4 => "SIGILL".to_string(),
        8 => "SIGFPE".to_string(),
        7 => "SIGBUS".to_string(),
        9 => "SIGKILL".to_string(),
        15 => "SIGTERM".to_string(),
        13 => "SIGPIPE".to_string(),
        other => other.to_string(),
    }
}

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

/// Limite por teste em projeto, em ms: 80% do total. O `zig build` só diz qual
/// teste travou se ele mesmo o encerrar; a sobra cobre a compilação, para isso
/// acontecer antes do limite total.
fn per_test_timeout_ms(timeout_ms: u64) -> u64 {
    (timeout_ms / 5 * 4).max(1)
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
#[derive(Debug, Clone)]
pub struct Options {
    /// `true` compila o arquivo solto mesmo dentro de um projeto.
    pub single: bool,
    /// Liga o arquivo solto com a libc; em projeto é erro.
    pub libc: bool,
    /// Limite da compilação informado pelo chamador. `None` = não informado:
    /// usa o padrão adaptativo (120000 ms com cache pronto, 600000 ms na
    /// primeira vez). `Some` vale sempre como foi passado.
    pub timeout: Option<Duration>,
    pub flags: BuildFlags,
}

/// Modos de otimização do Zig.
pub const OPTIMIZE_MODES: &[&str] = &["debug", "safe", "fast", "small"];

/// Opções repassadas ao compilador ou ao `build.zig`.
#[derive(Debug, Clone, Default)]
pub struct BuildFlags {
    /// Um de [`OPTIMIZE_MODES`].
    pub optimize: Option<String>,
    /// Alvo, como `x86_64-windows`.
    pub target: Option<String>,
    /// Opções do build.zig no formato `nome` ou `nome=valor` (com ou sem `-D`).
    pub defines: Vec<String>,
    /// Passo do build.zig no lugar do padrão.
    pub step: Option<String>,
    /// Só roda os testes cujo nome contém este texto.
    pub filter: Option<String>,
}

impl BuildFlags {
    /// Confere os valores antes de chamar o Zig: nada aqui pode virar outra
    /// opção da linha de comando.
    fn check(&self, project: bool) -> Result<(), RunError> {
        let bad = |m: String| Err(RunError::Usage(m));
        if let Some(o) = self.optimize.as_deref().filter(|o| !OPTIMIZE_MODES.contains(o)) {
            return bad(format!("Otimização inválida: '{o}'. Use {}.", OPTIMIZE_MODES.join(", ")));
        }
        if let Some(t) = self.target.as_deref().filter(|t| t.is_empty() || t.starts_with('-')) {
            return bad(format!("Alvo inválido: '{t}'. Exemplo: x86_64-windows."));
        }
        if !project && (self.step.is_some() || !self.defines.is_empty()) {
            return bad("As opções -D e o passo só valem em projeto (com build.zig).".into());
        }
        if let Some(s) = self.step.as_deref().filter(|s| s.is_empty() || s.starts_with('-')) {
            return bad(format!("Passo inválido: '{s}'."));
        }
        for d in &self.defines {
            let name = d.strip_prefix("-D").unwrap_or(d).split('=').next().unwrap_or_default();
            if name.is_empty() || name.starts_with('-') {
                return bad(format!("Opção inválida: '{d}'. Use nome ou nome=valor."));
            }
        }
        Ok(())
    }

    fn add_to_file(&self, cmd: &mut Command, mode: Mode) {
        if let Some(o) = &self.optimize {
            cmd.arg(format!("-O{o}"));
        }
        if let Some(t) = &self.target {
            cmd.arg("-target").arg(t);
        }
        if let Some(f) = self.filter.as_ref().filter(|_| mode == Mode::Test) {
            cmd.arg("--test-filter").arg(f);
        }
    }

    fn add_to_project(&self, cmd: &mut Command, mode: Mode) {
        if let Some(o) = &self.optimize {
            cmd.arg(format!("-Doptimize={o}"));
        }
        if let Some(t) = &self.target {
            cmd.arg(format!("-Dtarget={t}"));
        }
        for d in &self.defines {
            cmd.arg(format!("-D{}", d.strip_prefix("-D").unwrap_or(d)));
        }
        if let Some(f) = self.filter.as_ref().filter(|_| mode == Mode::Test) {
            cmd.arg(format!("-Dtest-filter={f}"));
        }
    }
}

/// Erros que impedem a execução (antes ou durante a chamada do Zig).
#[derive(Debug)]
pub enum RunError {
    /// O argumento não aponta para um arquivo/projeto existente.
    FileNotFound(String),
    /// O argumento é uma pasta, mas não tem `build.zig`.
    NotAProject(String),
    /// Pediram libc para um projeto, onde quem decide é o build.zig.
    LibcInProject,
    /// Opção com valor inválido ou fora de lugar.
    Usage(String),
    /// O argumento é uma pasta onde só um arquivo serve (`fmt`).
    IsDirectory(String),
    /// Falha de I/O (diretório temporário, spawn do Zig, etc.).
    Io(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::FileNotFound(arg) => write!(f, "Arquivo não encontrado: {arg}"),
            RunError::NotAProject(arg) => write!(
                f,
                "A pasta {arg} não tem build.zig. Aponte para um arquivo .zig ou para a pasta do projeto."
            ),
            RunError::LibcInProject => write!(
                f,
                "A opção libc só vale para arquivo solto. Em projeto, use .link_libc = true no \
                 b.createModule do build.zig; para compilar só este arquivo, junte a opção single."
            ),
            RunError::IsDirectory(arg) => {
                write!(f, "{arg} é uma pasta; informe um arquivo .zig.")
            }
            RunError::Io(msg) | RunError::Usage(msg) => f.write_str(msg),
        }
    }
}

/// Resultado de uma execução do Zig, sem efeitos de saída.
#[derive(Debug)]
pub struct RunOutcome {
    pub success: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub stderr: String,
    /// Pasta do projeto no modo projeto; `None` no modo arquivo solto.
    pub project: Option<PathBuf>,
    /// `true` quando os diagnósticos foram entendidos (sem cair no genérico).
    pub diagnostics_parsed: bool,
    pub timed_out: bool,
    pub output_limit: bool,
    /// Ressalva de um sucesso que não verificou o código (ver
    /// [`NOTHING_COMPILED`] e [`NO_TESTS`]).
    pub warning: Option<&'static str>,
    /// Diagnósticos além do teto, que ficaram de fora.
    pub omitted: usize,
}

/// Ressalva do `build` de projeto que deu certo sem compilar nada.
const NOTHING_COMPILED: &str = "nada foi compilado: o passo padrão do build.zig não inclui \
    nenhum executável, biblioteca ou objeto, então o código não foi verificado. Rode os testes \
    (test / zig_test) ou inclua o artefato no passo padrão (b.installArtifact).";

/// Ressalva do `test` cujo passo não executa teste nenhum.
const NO_TEST_STEP: &str = "nenhum teste rodou: o passo test do build.zig não executa testes. \
    Faça-o depender de b.addRunArtifact(b.addTest(...)).";

/// Ressalva do `test` que rodou um binário sem testes.
const NO_TESTS: &str = "nenhum teste rodou: não há testes no arquivo raiz. O Zig só coleta os de \
    outro arquivo se ele for citado dentro de um bloco test do arquivo raiz, \
    como test { _ = @import(\"outro.zig\"); }";

/// Ressalva do `test` em que todos os testes devolveram `error.SkipZigTest`.
const ALL_SKIPPED: &str = "nenhum teste rodou até o fim: todos foram pulados (error.SkipZigTest).";

/// Ressalva do `test` com filtro que não achou teste nenhum.
const NO_FILTER_MATCH: &str = "nenhum teste rodou: nenhum tem o texto do filtro no nome.";

/// Ressalvas de um arquivo do projeto que o build não alcançou: o sucesso do
/// projeto não diz nada sobre ele.
const FILE_NOT_BUILT: &str = "este arquivo não foi verificado: nenhum módulo compilado pelo \
    build.zig o importa. Ligue-o ao projeto com @import ou no build.zig, ou compile só ele \
    com a opção single.";
const FILE_NOT_TESTED: &str = "os testes deste arquivo não rodaram: ele não faz parte do módulo \
    raiz de nenhum addTest do build.zig. Ligue-o ao passo test, ou rode só ele com a opção single.";

/// Prefixo das linhas do `--verbose`, com os comandos que o Zig executou.
const VERBOSE: &str = "info(verbose): ";

/// Separa da saída os comandos mostrados pelo `--verbose`.
fn split_verbose(stderr: &str) -> (String, Vec<&str>) {
    let mut rest = String::with_capacity(stderr.len());
    let mut commands = Vec::new();
    for line in stderr.split_inclusive('\n') {
        match line.strip_prefix(VERBOSE) {
            Some(cmd) => commands.push(cmd.trim_end()),
            None => rest.push_str(line),
        }
    }
    (rest, commands)
}

/// Arquivos raiz (`-Mnome=caminho`) de um comando do Zig, na ordem.
fn module_roots(command: &str) -> Vec<&str> {
    command
        .split(" -M")
        .skip(1)
        .filter_map(|m| m.split_once('=').map(|(_, path)| path.split(" -").next().unwrap_or(path)))
        .collect()
}

/// Ressalva quando `file` não foi alcançado pelos comandos do build. Um teste
/// só é coletado no módulo raiz do `zig test`, não nos que ele importa por nome.
fn unreached_warning(mode: Mode, file: &Path, project: &Path, commands: &[&str]) -> Option<&'static str> {
    let mut roots = Vec::new();
    for cmd in commands.iter().filter(|c| !c.contains(" -M@build=")) {
        let found = module_roots(cmd);
        match mode {
            Mode::Build => roots.extend(found),
            Mode::Test if cmd.contains("zig test ") => roots.extend(found.first()),
            Mode::Test => {}
        }
    }
    if roots.is_empty() {
        return None;
    }
    if mode == Mode::Build {
        roots.push("build.zig");
    }
    let roots: Vec<PathBuf> =
        roots.iter().filter_map(|r| std::fs::canonicalize(project.join(r)).ok()).collect();
    (!crate::scan::reachable_files(&roots).contains(file)).then_some(match mode {
        Mode::Build => FILE_NOT_BUILT,
        Mode::Test => FILE_NOT_TESTED,
    })
}

/// Separa o resumo do `zig build --summary all` (passos e contagem de testes)
/// do resto da saída.
fn split_build_summary(stderr: &str) -> (&str, Option<&str>) {
    const HEADER: &str = "Build Summary:";
    let start = match stderr.rfind(&format!("\n{HEADER}")) {
        Some(i) => i + 1,
        None if stderr.starts_with(HEADER) => 0,
        None => return (stderr, None),
    };
    (&stderr[..start], Some(&stderr[start..]))
}

/// Nomes dos passos de um resumo, sem o desenho da árvore.
fn summary_steps(summary: &str) -> impl Iterator<Item = &str> {
    summary.lines().skip(1).map(|l| l.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

/// Ressalva de um `build` de projeto bem-sucedido, pelo resumo do Zig. Passo
/// vindo do cache também conta como compilado.
fn build_warning(summary: &str) -> Option<&'static str> {
    (!summary_steps(summary).any(|s| s.starts_with("compile "))).then_some(NOTHING_COMPILED)
}

/// Ressalva de um `test` de projeto bem-sucedido. Um passo que roda outra
/// coisa (`run exe ...`, `run sh`) vale como teste. Com executor de testes
/// próprio o Zig não conta os testes: não há como saber, então não avisa.
fn project_test_warning(summary: &str, build_zig: &str) -> Option<&'static str> {
    let header = summary.lines().next().unwrap_or_default();
    if let Some((before, _)) = header.split_once(" tests passed") {
        let passed = before.rsplit(' ').next().and_then(|n| n.split('/').next());
        return (passed == Some("0")).then_some(ALL_SKIPPED);
    }
    let runs: Vec<&str> = summary_steps(summary).filter(|s| s.starts_with("run ")).collect();
    if runs.is_empty() {
        return Some(NO_TEST_STEP);
    }
    let uncounted = ["test_runner", "use_llvm"].iter().any(|w| build_zig.contains(w));
    (!uncounted && runs.iter().all(|s| s.starts_with("run test "))).then_some(NO_TESTS)
}

/// Ressalva de um `zig test` de arquivo solto bem-sucedido, pela última linha.
fn single_test_warning(stderr: &str) -> Option<&'static str> {
    let last = stderr.trim_end().lines().next_back()?;
    if last == "All 0 tests passed." {
        return Some(NO_TESTS);
    }
    (last.starts_with("0 passed; ") && last.ends_with(" skipped; 0 failed.")).then_some(ALL_SKIPPED)
}

/// O que os testes imprimiram em um sucesso, sem as linhas do executor de testes
/// (`1/2 a.test.x...OK`, `All 2 tests passed.`). `None` se nada sobrou.
pub fn test_output(stderr: &str) -> Option<String> {
    let mut out = String::new();
    // Em projeto, o Zig põe antes o caminho do passo: `test` / `+- run test stderr`.
    let is_tree = |l: &str| l.trim_start().starts_with("+- ");
    let lines: Vec<&str> = stderr.lines().collect();
    for (i, &line) in lines.iter().enumerate() {
        if is_tree(line) || lines.get(i + 1).is_some_and(|n| is_tree(n)) || line.starts_with("failed command: ") {
            continue;
        }
        let mut text = line;
        if let Some((count, rest)) = line.split_once(' ') {
            let numbered = count.split_once('/').is_some_and(|(a, b)| {
                [a, b].iter().all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            });
            if let Some((_, printed)) = rest.split_once("...").filter(|_| numbered) {
                text = printed;
            }
        }
        let summary = text.starts_with("All ") && text.ends_with(" passed.")
            || text.contains(" passed; ") && text.ends_with(" failed.");
        if summary || matches!(text, "" | "OK" | "SKIP") {
            continue;
        }
        out.push_str(text.strip_suffix("OK").unwrap_or(text));
        out.push('\n');
    }
    (!out.trim().is_empty()).then(|| truncate_stream_text(out.trim_end()))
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
    /// Código de saída; `None` se morto por sinal, tempo limite ou limite de saída.
    pub exit_code: Option<i32>,
    /// Nome do sinal (ex.: `"SIGABRT"`) ou número se morto por sinal.
    pub signal: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub output_limit: bool,
}

/// Erro na escolha do executável em modo projeto.
#[derive(Debug, PartialEq, Eq)]
pub enum BinError {
    /// Projeto gerou vários executáveis e nenhum nome foi informado.
    Ambiguous(Vec<String>),
    /// Executável pedido não existe em `<prefixo>/bin`.
    NotFound { requested: String, available: Vec<String> },
    /// `bin` informado em modo arquivo solto.
    OnlyForProject,
}

impl BinError {
    pub fn format_message(&self, param: &str) -> String {
        match self {
            BinError::Ambiguous(names) => format!(
                "Projeto gerou vários executáveis ({}). Informe qual rodar com {param}.",
                names.join(", ")
            ),
            BinError::NotFound { requested, available } if available.is_empty() => format!(
                "Executável '{requested}' não encontrado: o projeto não instalou executáveis em bin/."
            ),
            BinError::NotFound { requested, available } => format!(
                "Executável '{requested}' não encontrado. Disponíveis: {}.",
                available.join(", ")
            ),
            BinError::OnlyForProject => {
                format!("{param} só se aplica a projetos (com build.zig).")
            }
        }
    }
}

/// Opções de compilação e execução para `run_exe` (`zig_run`).
pub struct RunExeOptions<'a> {
    pub timeout: Duration,
    pub single: bool,
    pub libc: bool,
    pub bin: Option<&'a str>,
    pub args: &'a [String],
    pub stdin: Option<&'a str>,
    pub flags: BuildFlags,
}

/// Opções do comando `run` no CLI.
pub struct CliRunOptions {
    pub single: bool,
    pub libc: bool,
    pub bin: Option<String>,
    pub args: Vec<String>,
    pub flags: BuildFlags,
}

/// Resultado de compilar-e-rodar: ou a compilação falhou (diagnósticos),
/// ou a escolha do executável falhou, ou o programa rodou (saída capturada).
#[derive(Debug)]
pub enum RunExeOutcome {
    CompileFailed(RunOutcome),
    BinError(BinError),
    Executed {
        report: ExecReport,
        project: Option<PathBuf>,
        /// `"bin/<nome>"` ou `"zig build run"` no modo projeto; `None` em arquivo solto.
        ran: Option<String>,
    },
}

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Alvo resolvido: arquivo solto ou pasta de projeto.
enum Target {
    /// `libc`: ligar com a libc (`-lc`).
    File { path: PathBuf, libc: bool },
    /// `file`: arquivo do projeto que foi pedido, quando não a pasta.
    Project { root: PathBuf, file: Option<PathBuf> },
}

/// Resolve o argumento em arquivo solto ou projeto. A pasta precisa conter
/// `build.zig`; um arquivo dentro de projeto sobe até achá-lo, a menos que
/// `single` force o modo solto. `libc` só vale para arquivo solto.
fn resolve_target(arg: &str, single: bool, libc: bool) -> Result<Target, RunError> {
    let path =
        std::fs::canonicalize(arg).map_err(|_| RunError::FileNotFound(arg.to_string()))?;
    if path.is_dir() {
        return match project::find_project(&path) {
            Some(_) if libc => Err(RunError::LibcInProject),
            Some(p) => Ok(Target::Project { root: p, file: None }),
            None => Err(RunError::NotAProject(arg.to_string())),
        };
    }
    if !path.is_file() {
        return Err(RunError::FileNotFound(arg.to_string()));
    }
    if !single {
        if let Some(p) = project::find_project(&path) {
            if libc {
                return Err(RunError::LibcInProject);
            }
            let file = Some(path).filter(|f| *f != p.join("build.zig"));
            return Ok(Target::Project { root: p, file });
        }
    }
    Ok(Target::File { path, libc })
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
/// pode ser capturado), mata o filho (ou o grupo de processos do filho quando
/// `own_group` é `true`) e apaga a pasta temporária. Fica em outra sessão
/// (`process_group(0)`), então sobrevive à morte do pai; ao fim normal da
/// invocação é dispensado por `dismiss`.
fn spawn_watchdog(child_pid: u32, work: &Path, own_group: bool) -> Option<Child> {
    let parent = std::process::id();
    let kill_target = if own_group { format!("-{child_pid}") } else { format!("{child_pid}") };
    let script = format!(
        "while kill -0 {parent} 2>/dev/null; do sleep 0.05; done; \
         if kill -0 {child} 2>/dev/null; then kill -KILL {target} 2>/dev/null; fi; \
         rm -rf -- \"$1\" 2>/dev/null",
        parent = parent,
        child = child_pid,
        target = kill_target,
    );
    Command::new("sh")
        .arg("-c")
        .arg(script)
        // A pasta vai como argumento: no texto do script, uma aspa no TMPDIR
        // quebraria o comando.
        .arg("anvil-zig-vigia")
        .arg(work)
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

/// Saída capturada de um comando zig, com estado de timeout e limite de saída.
struct ZigRun {
    status: Option<ExitStatus>,
    stderr: String,
    timed_out: bool,
    output_limit: bool,
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn total_output_bytes(out_path: &Path, err_path: &Path) -> u64 {
    file_len(out_path).saturating_add(file_len(err_path))
}

/// Lê até `limit` bytes de `path`, nunca alocando acima do teto.
fn read_capped(path: &Path, limit: u64) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = file.take(limit).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Largura esperada em bytes de um caractere UTF-8 dado o primeiro byte.
fn utf8_char_width(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if (b & 0xE0) == 0xC0 {
        2
    } else if (b & 0xF0) == 0xE0 {
        3
    } else if (b & 0xF8) == 0xF0 {
        4
    } else {
        1
    }
}

/// Remove do fim uma sequência UTF-8 incompleta cortada no meio.
fn trim_head_utf8(buf: &[u8]) -> &[u8] {
    let mut i = buf.len();
    while i > 0 && buf.len() - i < 4 {
        i -= 1;
        let b = buf[i];
        if (b & 0xC0) != 0x80 {
            let avail = buf.len() - i;
            if utf8_char_width(b) > avail {
                return &buf[..i];
            }
            break;
        }
    }
    buf
}

/// Pula bytes de continuação UTF-8 no início de uma fatia cortada no meio.
fn trim_tail_utf8(buf: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < buf.len() && i < 3 && (buf[i] & 0xC0) == 0x80 {
        i += 1;
    }
    &buf[i..]
}

/// Junta cabeça e cauda cortadas em fronteira UTF-8 com a linha de omissão.
fn join_head_tail(head: &[u8], tail: &[u8], total_len: u64) -> String {
    let head = trim_head_utf8(head);
    let tail = trim_tail_utf8(tail);
    let omitted = total_len.saturating_sub(head.len() as u64 + tail.len() as u64);
    let head_str = String::from_utf8_lossy(head);
    let tail_str = String::from_utf8_lossy(tail);
    let mut out = String::with_capacity(head_str.len() + tail_str.len() + 64);
    out.push_str(&head_str);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("[... {omitted} bytes omitidos ...]\n"));
    out.push_str(&tail_str);
    out
}

fn read_up_to(file: &mut std::fs::File, limit: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(limit);
    let _ = file.by_ref().take(limit as u64).read_to_end(&mut buf);
    buf
}

/// Lê um fluxo de saída para `zig_run` sem nunca carregar o arquivo inteiro
/// em memória: até 32 KiB lê tudo; acima disso lê só os primeiros 24 KiB e os
/// últimos 8 KiB, cortando em fronteira de caractere UTF-8.
pub fn read_stream_bounded(path: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(meta) = file.metadata() else {
        return String::new();
    };
    let len = meta.len();
    if len <= MAX_STREAM_BYTES as u64 {
        let buf = read_up_to(&mut file, len as usize);
        return String::from_utf8_lossy(&buf).into_owned();
    }
    let head = read_up_to(&mut file, STREAM_HEAD_BYTES);
    let tail_offset = len - STREAM_TAIL_BYTES as u64;
    if file.seek(SeekFrom::Start(tail_offset)).is_err() {
        return join_head_tail(&head, &[], len);
    }
    let tail = read_up_to(&mut file, STREAM_TAIL_BYTES);
    join_head_tail(&head, &tail, len)
}

/// Corta um texto já em memória com o mesmo teto de 32 KiB (24 KiB + aviso + 8 KiB).
pub fn truncate_stream_text(text: &str) -> String {
    let bytes = text.as_bytes();
    if bytes.len() <= MAX_STREAM_BYTES {
        return text.to_string();
    }
    let head = &bytes[..STREAM_HEAD_BYTES];
    let tail = &bytes[bytes.len() - STREAM_TAIL_BYTES..];
    join_head_tail(head, tail, bytes.len() as u64)
}

fn io_err(e: std::io::Error) -> RunError {
    RunError::Io(format!("Falha ao executar comando: {e}"))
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

/// Sinal real do programa no fallback `zig build run`, quando reportado pelo Zig.
fn parse_program_signal(stderr: &str) -> Option<String> {
    for line in stderr.lines() {
        if let Some((_, rest)) = line.split_once("terminated with signal ") {
            let sig = rest.trim().trim_end_matches(':');
            if !sig.is_empty() {
                let name = match sig {
                    "ABRT" | "SEGV" | "ILL" | "FPE" | "BUS" | "KILL" | "TERM" | "PIPE" => {
                        format!("SIG{sig}")
                    }
                    other => other.to_string(),
                };
                return Some(name);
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
    if let Some((name, _)) = rest.rsplit_once("' travou: ") {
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
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.filter_map(|e| e.ok()) {
            // Sem seguir links simbólicos: um link para a pasta pai daria voltas.
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with('.') || n == "zig-out" {
                    continue;
                }
                stack.push(p);
            } else if ft.is_file() && p.extension().map(|x| x == "zig").unwrap_or(false) {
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

/// Resultado bruto da espera por um processo capturado em arquivos.
struct WaitResult {
    status: Option<ExitStatus>,
    timed_out: bool,
    output_limit: bool,
    out_path: PathBuf,
    err_path: PathBuf,
}

/// Roda `cmd` com stdout/stderr em arquivos na pasta `work`, stdin opcional em
/// arquivo (ou nulo), em grupo de processos próprio com vigia, e espera em
/// ciclos de 20 ms respeitando `timeout`, teto de 16 MiB em disco e Ctrl+C.
fn spawn_captured(
    cmd: &mut Command,
    work: &Path,
    prefix: &str,
    stdin: Option<&str>,
    timeout: Duration,
) -> Result<WaitResult, RunError> {
    let out_path = work.join(format!("{prefix}-stdout"));
    let err_path = work.join(format!("{prefix}-stderr"));
    let stdin_stdio = match stdin {
        Some(text) => {
            let in_path = work.join(format!("{prefix}-stdin"));
            std::fs::write(&in_path, text).map_err(io_err)?;
            Stdio::from(std::fs::File::open(&in_path).map_err(io_err)?)
        }
        None => Stdio::null(),
    };
    let out_file = std::fs::File::create(&out_path).map_err(io_err)?;
    let err_file = std::fs::File::create(&err_path).map_err(io_err)?;
    let mut child = cmd
        .stdin(stdin_stdio)
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file))
        .process_group(0)
        .spawn()
        .map_err(io_err)?;
    let mut watchdog = spawn_watchdog(child.id(), work, true);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut output_limit = false;
    let status = loop {
        match child.try_wait().map_err(io_err)? {
            Some(s) => {
                // O que o programa deixou rodando em segundo plano morre com ele.
                unsafe { kill(-(child.id() as i32), SIGKILL) };
                break Some(s);
            }
            None => {
                if stop_requested() {
                    kill_tree(&mut child);
                    break None;
                }
                if total_output_bytes(&out_path, &err_path) > MAX_OUTPUT_BYTES {
                    kill_tree(&mut child);
                    output_limit = true;
                    break None;
                }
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
    Ok(WaitResult { status, timed_out, output_limit, out_path, err_path })
}

/// Roda um comando zig (build/test) com stdout/stderr em arquivos e teto de
/// 16 MiB em disco, preservando o texto para o analisador de diagnósticos.
fn run_zig_captured(cmd: &mut Command, work: &Path, timeout: Duration) -> Result<ZigRun, RunError> {
    let w = spawn_captured(cmd, work, "zig", None, timeout)?;
    let stderr = if w.output_limit {
        read_stream_bounded(&w.err_path)
    } else {
        read_capped(&w.err_path, MAX_OUTPUT_BYTES)
    };
    Ok(ZigRun {
        status: w.status,
        stderr,
        timed_out: w.timed_out,
        output_limit: w.output_limit,
    })
}

/// Converte a saída do Zig em `RunOutcome` (diagnósticos estruturados),
/// com caminhos absolutos e tratamento de tempo limite e limite de saída.
#[allow(clippy::too_many_arguments)]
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
        let ms = timeout.as_millis() as u64;
        let file = fallback.display().to_string();
        // Arquivo solto: a saída parcial diz qual teste estava rodando e quais
        // já tinham falhado. Em projeto o Zig só imprime no fim.
        let mut diagnostics = Vec::new();
        if mode == Mode::Test && project.is_none() {
            let source = std::fs::read_to_string(fallback).unwrap_or_default();
            // Com um teste rodando, a compilação já acabou: sem aviso de cache.
            let reason = timeout_message(ms, true);
            if let Some(hung) = diagnostics::parse_hung_test(&zr.stderr, &file, &source, &reason) {
                let tc_root = tc.root.display().to_string();
                diagnostics.push(hung);
                diagnostics.extend(diagnostics::parse_test_failures(&zr.stderr, &file, &source, &tc_root));
            }
        }
        if diagnostics.is_empty() {
            let mut message = timeout_message(ms, ready);
            if mode == Mode::Test && project.is_some() {
                message.push_str(
                    "; se foi um teste travado, aumente o limite para o nome dele aparecer",
                );
            }
            diagnostics.push(Diagnostic {
                file,
                line: 1,
                column: 1,
                message,
                detail: None,
                notes: Vec::new(),
            });
        }
        return RunOutcome {
            success: false,
            diagnostics,
            stderr: zr.stderr,
            project,
            diagnostics_parsed: true,
            timed_out: true,
            output_limit: false,
            warning: None,
            omitted: 0,
        };
    }
    if zr.output_limit {
        return RunOutcome {
            success: false,
            diagnostics: vec![Diagnostic {
                file: fallback.display().to_string(),
                line: 1,
                column: 1,
                message: "limite de saída de 16 MiB estourado; processos encerrados".to_string(),
                detail: None,
                notes: Vec::new(),
            }],
            stderr: zr.stderr,
            project,
            diagnostics_parsed: true,
            timed_out: false,
            output_limit: true,
            warning: None,
            omitted: 0,
        };
    }
    if zr.status.map(|s| s.success()).unwrap_or(false) {
        let (mut stderr, mut warning) = (zr.stderr, None);
        if project.is_some() {
            let (rest, summary) = split_build_summary(&stderr);
            warning = summary.and_then(|s| match mode {
                Mode::Build => build_warning(s),
                Mode::Test => {
                    project_test_warning(s, &std::fs::read_to_string(fallback).unwrap_or_default())
                }
            });
            stderr = rest.to_string();
        } else if mode == Mode::Test {
            warning = single_test_warning(&stderr);
        }
        return RunOutcome {
            success: true,
            diagnostics: Vec::new(),
            stderr,
            project,
            diagnostics_parsed: true,
            timed_out: false,
            output_limit: false,
            warning,
            omitted: 0,
        };
    }

    let mut diags = diagnostics::parse_compile_errors(&zr.stderr, &tc.root.display().to_string());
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
        let tc_root = tc.root.display().to_string();
        diags = diagnostics::parse_unlocated_errors(
            &zr.stderr,
            &fallback.display().to_string(),
            &tc_root,
        );
        absolutize(&mut diags, base);
    }
    for d in diags.iter_mut().filter(|d| d.detail.is_none() && needs_libc(&d.message)) {
        d.detail = Some(if project.is_some() { LIBC_HINT_PROJECT } else { LIBC_HINT_FILE }.into());
    }
    for d in diags.iter_mut().filter(|d| d.message == "invalid option: \"test-filter\"") {
        d.detail = Some(FILTER_HINT.into());
    }
    let diagnostics_parsed = !diags.is_empty();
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
            detail: diagnostics::clean_detail(&zr.stderr),
            notes: Vec::new(),
        });
    }
    RunOutcome {
        success: false,
        diagnostics: diags,
        stderr: zr.stderr,
        project,
        diagnostics_parsed,
        timed_out: false,
        output_limit: false,
        warning: None,
        omitted: 0,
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
    let target = resolve_target(arg, opts.single, opts.libc)?;
    let work = temp_workdir()?;
    let result = execute_inner(mode, tc, &target, &work, opts.timeout, &opts.flags);
    let _ = std::fs::remove_dir_all(&work);
    result
}

const LIBC_HINT_FILE: &str = "falta a libc: use --libc (no MCP, libc: true)";
const LIBC_HINT_PROJECT: &str =
    "falta a libc: acrescente .link_libc = true ao b.createModule do build.zig";

const FILTER_HINT: &str = "o filtro vai para o build.zig como -Dtest-filter. Declare a opção: \
    const filters = b.option([]const []const u8, \"test-filter\", \"Filtra os testes\") orelse &.{}; \
    e passe .filters = filters ao b.addTest. Ou rode só o arquivo com a opção single.";

/// Erros do Zig que só dizem que a libc não foi pedida.
fn needs_libc(message: &str) -> bool {
    message.starts_with("dependency on libc must be explicitly specified")
        || message == "C allocator is only available when linking against libc"
}

/// Por padrão o Zig esconde o fim do rastro de um erro, justamente onde está a
/// linha do usuário quando o erro é acusado dentro da std.
const REFERENCE_TRACE: &str = "-freference-trace=64";

fn execute_inner(
    mode: Mode,
    tc: &Toolchain,
    target: &Target,
    work: &Path,
    timeout: Option<Duration>,
    flags: &BuildFlags,
) -> Result<RunOutcome, RunError> {
    flags.check(matches!(target, Target::Project { .. }))?;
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
        Target::File { path: file, libc } => {
            let base = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            let mut cmd = Command::new(&tc.zig);
            cmd.arg(mode.zig_subcommand())
                .arg(file)
                .args(["--color", "off", REFERENCE_TRACE])
                // -femit-bin tem valor opcional: precisa da forma anexada com '='.
                .arg(format!("-femit-bin={}", work.join("out").display()))
                .current_dir(&base);
            if *libc {
                cmd.arg("-lc");
            }
            flags.add_to_file(&mut cmd, mode);
            add_cache(&mut cmd, &local, &global);
            (cmd, base, file.clone(), None)
        }
        Target::Project { root: proj, .. } => {
            let mut cmd = Command::new(&tc.zig);
            cmd.arg("build");
            if let Some(step) = mode.build_step().or(flags.step.as_deref()) {
                cmd.arg(step);
            }
            flags.add_to_project(&mut cmd, mode);
            if mode == Mode::Test && tc.supports_test_timeout() {
                let ms = per_test_timeout_ms(timeout.as_millis() as u64);
                cmd.arg("--test-timeout").arg(format!("{ms}ms"));
            }
            // `--summary all` lista os passos: mostra se algo foi mesmo
            // compilado ou testado. `--verbose` mostra os módulos de cada passo,
            // mesmo dos que vêm do cache.
            cmd.args(["--summary", "all", "--verbose", "--color", "off", REFERENCE_TRACE])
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
    let mut zr = run_zig_captured(&mut cmd, work, timeout)?;
    let mut unreached = None;
    if let Target::Project { root, file } = target {
        let (rest, commands) = split_verbose(&zr.stderr);
        unreached = file.as_ref().and_then(|f| unreached_warning(mode, f, root, &commands));
        zr.stderr = rest;
    }
    let mut outcome = outcome_from_output(zr, mode, tc, &base, &fallback, project, timeout, ready);
    if flags.step.is_some() && outcome.warning == Some(NOTHING_COMPILED) {
        outcome.warning = None;
    }
    if flags.filter.is_some() && outcome.warning == Some(NO_TESTS) {
        outcome.warning = Some(NO_FILTER_MATCH);
    }
    if outcome.success && outcome.warning.is_none() {
        outcome.warning = unreached;
    }
    outcome.omitted = diagnostics::cap_diagnostics(&mut outcome.diagnostics);
    // Compilação com sucesso: marca o cache global como pronto para este
    // modo/versão, para as próximas usarem o limite padrão menor. Se nada foi
    // compilado, o cache continua como estava.
    if outcome.success && !matches!(outcome.warning, Some(NOTHING_COMPILED | NO_TEST_STEP)) {
        cache::mark_ready(&global, &version, kind);
    }
    Ok(outcome)
}

/// Modo do alvo para o marcador de cache: arquivo solto (`file`) ou projeto
/// (`project`).
fn target_kind(target: &Target) -> &'static str {
    match target {
        Target::File { .. } => "file",
        Target::Project { .. } => "project",
    }
}

/// Formata `file_arg` no lugar com `zig fmt`. Erros de sintaxe viram
/// diagnósticos; o stdout do Zig lista os arquivos reescritos.
pub fn fmt(tc: &Toolchain, file_arg: &str) -> Result<FmtOutcome, RunError> {
    if Path::new(file_arg).is_dir() {
        return Err(RunError::IsDirectory(file_arg.to_string()));
    }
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

    let mut diags = diagnostics::parse_compile_errors(&stderr, "");
    absolutize(&mut diags, file.parent().unwrap_or(Path::new(".")));
    if diags.is_empty() {
        diags.push(Diagnostic {
            file: file.display().to_string(),
            line: 1,
            column: 1,
            message: format!("zig saiu com {}", output.status),
            detail: diagnostics::clean_detail(&stderr),
            notes: Vec::new(),
        });
    }
    Ok(FmtOutcome { success: false, changed: false, diagnostics: diags })
}

/// Roda `cmd` com stdout/stderr limitados a 16 MiB em disco e 32 KiB por
/// fluxo na resposta, stdin opcional via arquivo temporário e tempo limite.
fn exec_with_timeout(
    cmd: &mut Command,
    stdin: Option<&str>,
    timeout: Duration,
    work: &Path,
) -> Result<ExecReport, RunError> {
    let w = spawn_captured(cmd, work, "run", stdin, timeout)?;
    let exit_code = w.status.and_then(|s| s.code());
    let signal = w.status.and_then(|s| s.signal()).map(signal_name);
    Ok(ExecReport {
        exit_code,
        signal,
        stdout: read_stream_bounded(&w.out_path),
        stderr: read_stream_bounded(&w.err_path),
        timed_out: w.timed_out,
        output_limit: w.output_limit,
    })
}

/// Lista, em ordem alfabética, os arquivos executáveis regulares em `bin_dir`.
fn list_executables(bin_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    names
}

/// Escolhe o executável a rodar em `<prefixo>/bin`. `Ok(Some(nome))` roda
/// `bin/<nome>`; `Ok(None)` indica nenhum executável (fallback `zig build run`).
fn select_executable(bins: &[String], requested: Option<&str>) -> Result<Option<String>, BinError> {
    match requested {
        Some(req) => {
            if bins.iter().any(|b| b == req) {
                Ok(Some(req.to_string()))
            } else {
                Err(BinError::NotFound {
                    requested: req.to_string(),
                    available: bins.to_vec(),
                })
            }
        }
        None => match bins.len() {
            0 => Ok(None),
            1 => Ok(Some(bins[0].clone())),
            _ => Err(BinError::Ambiguous(bins.to_vec())),
        },
    }
}

/// Executável escolhido após a compilação bem-sucedida, compartilhado entre
/// `zig_run` (MCP) e `anvil-zig run` (CLI).
enum PreparedRun {
    Binary {
        bin: PathBuf,
        cwd: PathBuf,
        project: Option<PathBuf>,
        ran: Option<String>,
    },
    BuildRun {
        proj: PathBuf,
        prefix: PathBuf,
        local: PathBuf,
        global: PathBuf,
    },
}

enum PrepareOutcome {
    Ready(PreparedRun),
    CompileFailed(RunOutcome),
    BinError(BinError),
}

/// Compila o alvo (reaproveitando `execute_inner`) e escolhe o executável a
/// rodar. Compartilhado entre `zig_run` e `anvil-zig run`.
fn prepare_run(
    tc: &Toolchain,
    target: &Target,
    work: &Path,
    bin: Option<&str>,
    flags: &BuildFlags,
) -> Result<PrepareOutcome, RunError> {
    if matches!(target, Target::File { .. }) && bin.is_some() {
        return Ok(PrepareOutcome::BinError(BinError::OnlyForProject));
    }
    let outcome = execute_inner(Mode::Build, tc, target, work, None, flags)?;
    if !outcome.success {
        return Ok(PrepareOutcome::CompileFailed(outcome));
    }
    let out = work.join("out");
    match target {
        Target::File { path: file, .. } => {
            let cwd = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            Ok(PrepareOutcome::Ready(PreparedRun::Binary {
                bin: out,
                cwd,
                project: None,
                ran: None,
            }))
        }
        Target::Project { root: proj, .. } => {
            let bin_dir = out.join("bin");
            let bins = list_executables(&bin_dir);
            match select_executable(&bins, bin) {
                Ok(Some(name)) => Ok(PrepareOutcome::Ready(PreparedRun::Binary {
                    bin: bin_dir.join(&name),
                    cwd: proj.clone(),
                    project: Some(proj.clone()),
                    ran: Some(format!("bin/{name}")),
                })),
                Ok(None) => {
                    let (local, global) = cache::ensure()
                        .map_err(|e| RunError::Io(format!("Falha ao criar cache: {e}")))?;
                    Ok(PrepareOutcome::Ready(PreparedRun::BuildRun {
                        proj: proj.clone(),
                        prefix: out,
                        local,
                        global,
                    }))
                }
                Err(err) => Ok(PrepareOutcome::BinError(err)),
            }
        }
    }
}

/// Monta o `Command` final a partir de um `PreparedRun` e dos argumentos.
fn command_for_prepared(
    tc: &Toolchain,
    prepared: &PreparedRun,
    args: &[String],
    flags: &BuildFlags,
) -> Command {
    match prepared {
        PreparedRun::Binary { bin, cwd, .. } => {
            let mut cmd = Command::new(bin);
            cmd.args(args).current_dir(cwd);
            cmd
        }
        PreparedRun::BuildRun { proj, prefix, local, global } => {
            let mut cmd = Command::new(&tc.zig);
            cmd.args(["build", "run"])
                .args(["--color", "off"])
                .arg("--prefix")
                .arg(prefix)
                .current_dir(proj);
            flags.add_to_project(&mut cmd, Mode::Build);
            add_cache(&mut cmd, local, global);
            if !args.is_empty() {
                cmd.arg("--").args(args);
            }
            cmd
        }
    }
}

/// Compila o alvo e, se a compilação passar, roda com tempo limite, limite de
/// saída, argumentos e stdin capturados.
pub fn run_exe(
    tc: &Toolchain,
    arg: &str,
    opts: RunExeOptions<'_>,
) -> Result<RunExeOutcome, RunError> {
    let target = resolve_target(arg, opts.single, opts.libc)?;
    let work = temp_workdir()?;
    let result = run_exe_inner(tc, &target, &work, &opts);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn run_exe_inner(
    tc: &Toolchain,
    target: &Target,
    work: &Path,
    opts: &RunExeOptions<'_>,
) -> Result<RunExeOutcome, RunError> {
    let prepared = match prepare_run(tc, target, work, opts.bin, &opts.flags)? {
        PrepareOutcome::Ready(p) => p,
        PrepareOutcome::CompileFailed(outcome) => return Ok(RunExeOutcome::CompileFailed(outcome)),
        PrepareOutcome::BinError(err) => return Ok(RunExeOutcome::BinError(err)),
    };
    let mut cmd = command_for_prepared(tc, &prepared, opts.args, &opts.flags);
    let mut report = exec_with_timeout(&mut cmd, opts.stdin, opts.timeout, work)?;
    match prepared {
        PreparedRun::Binary { project, ran, .. } => {
            Ok(RunExeOutcome::Executed { report, project, ran })
        }
        PreparedRun::BuildRun { proj, .. } => {
            // `zig build run` sai 1 quando o programa falha ou morre por sinal;
            // extrai código ou sinal real da saída do Zig quando houver.
            if !report.timed_out && !report.output_limit {
                if let Some(code) = parse_program_exit(&report.stderr) {
                    report.exit_code = Some(code);
                } else if let Some(sig) = parse_program_signal(&report.stderr) {
                    report.exit_code = None;
                    report.signal = Some(sig);
                }
            }
            Ok(RunExeOutcome::Executed {
                report,
                project: Some(proj),
                ran: Some("zig build run".to_string()),
            })
        }
    }
}

fn report_run_error(err: RunError) -> ExitCode {
    eprintln!("{err}");
    match err {
        RunError::FileNotFound(_) | RunError::NotAProject(_) | RunError::LibcInProject | RunError::Usage(_) | RunError::IsDirectory(_) => ExitCode::from(2),
        RunError::Io(_) => ExitCode::FAILURE,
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
        Err(err) => return report_run_error(err),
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

/// Monta o JSON de falha do comando `build` (compartilhado com `anvil-zig run`).
fn build_failure_payload(outcome: &RunOutcome) -> serde_json::Value {
    let cards = crate::cards::matching_cards(&outcome.diagnostics);
    if outcome.omitted > 0 {
        eprintln!("Aviso: mais {} erros ficaram de fora.", outcome.omitted);
    }
    if let Some(proj) = &outcome.project {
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
        Err(err) => return report_run_error(err),
    };

    if outcome.success {
        // Progresso do Zig (ex.: "All 1 tests passed.") vai para stderr;
        // stdout fica reservado ao JSON.
        eprint!("{}", outcome.stderr);
        if let Some(proj) = &outcome.project {
            let mut payload = serde_json::json!({ "project": proj, "diagnostics": [] });
            if let Some(warning) = outcome.warning {
                payload["warning"] = warning.into();
            }
            print_json(&payload);
        } else {
            println!("[]");
        }
        match outcome.warning {
            Some(warning) => eprintln!("Aviso: {warning}"),
            None => eprintln!("{}", mode.success_message()),
        }
        return ExitCode::SUCCESS;
    }

    print_json(&build_failure_payload(&outcome));
    ExitCode::FAILURE
}

/// Ponto de entrada do comando `run` no CLI: compila (reaproveitando
/// `prepare_run`), herda stdin/stdout/stderr sem limite de tempo nem de saída,
/// sai com o código do programa (128 + sinal se morrer por sinal) e limpa a
/// pasta temporária inclusive ao receber Ctrl+C.
pub fn run_cli(arg: &str, opts: CliRunOptions) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    let target = match resolve_target(arg, opts.single, opts.libc) {
        Ok(t) => t,
        Err(err) => return report_run_error(err),
    };
    let work = match temp_workdir() {
        Ok(w) => w,
        Err(err) => return report_run_error(err),
    };
    install_sigint_handler();
    let code = run_cli_inner(&tc, &target, &work, &opts);
    let _ = std::fs::remove_dir_all(&work);
    code
}

fn run_cli_inner(tc: &Toolchain, target: &Target, work: &Path, opts: &CliRunOptions) -> ExitCode {
    let prepared = match prepare_run(tc, target, work, opts.bin.as_deref(), &opts.flags) {
        Ok(PrepareOutcome::Ready(p)) => p,
        Ok(PrepareOutcome::CompileFailed(outcome)) => {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return ExitCode::from((128 + SIGINT) as u8);
            }
            print_json(&build_failure_payload(&outcome));
            return ExitCode::FAILURE;
        }
        Ok(PrepareOutcome::BinError(err)) => {
            eprintln!("{}", err.format_message("--bin"));
            return ExitCode::FAILURE;
        }
        Err(err) => return report_run_error(err),
    };
    if INTERRUPTED.load(Ordering::SeqCst) {
        return ExitCode::from((128 + SIGINT) as u8);
    }
    let mut cmd = command_for_prepared(tc, &prepared, &opts.args, &opts.flags);
    let mut child = match cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Falha ao executar programa: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut watchdog = spawn_watchdog(child.id(), work, false);
    let status = wait_interactive(&mut child);
    dismiss_watchdog(&mut watchdog);
    match status {
        Some(s) => exit_code_from_status(s),
        None => ExitCode::from((128 + SIGINT) as u8),
    }
}

fn wait_interactive(child: &mut Child) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    return terminate_on_sigint(child);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
}

/// Repassa o SIGINT e espera o programa encerrar por até `SIGINT_GRACE`. Um
/// segundo Ctrl+C nesse intervalo, ou o fim do prazo, mata o programa.
fn terminate_on_sigint(child: &mut Child) -> Option<ExitStatus> {
    INTERRUPTED.store(false, Ordering::SeqCst);
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    unsafe {
        kill(child.id() as i32, SIGINT);
    }
    let deadline = Instant::now() + SIGINT_GRACE;
    while Instant::now() < deadline && !INTERRUPTED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn exit_code_from_status(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        return ExitCode::from((code & 0xff) as u8);
    }
    if let Some(sig) = status.signal() {
        return ExitCode::from(((128 + sig) & 0xff) as u8);
    }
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
    fn verbose_separa_comandos_e_raizes_dos_modulos() {
        let (rest, cmds) = split_verbose(
            "a\ninfo(verbose): /z/zig build-exe -Odebug --dep u -Mroot=src/a b.zig -Odebug -Mu=src/u.zig --name x\nb\n",
        );
        assert_eq!(rest, "a\nb\n");
        assert_eq!(module_roots(cmds[0]), ["src/a b.zig", "src/u.zig"]);
        // Sem raiz conhecida não dá para afirmar nada.
        assert_eq!(unreached_warning(Mode::Build, Path::new("/x.zig"), Path::new("/"), &["zig build-exe a.c"]), None);
    }

    #[test]
    fn test_output_tira_as_linhas_do_executor() {
        assert_eq!(test_output("1/1 a.test.x...OK\nAll 1 tests passed.\n"), None);
        assert_eq!(test_output("1/2 a.test.x...V=1\nOK\n2/2 a.test.y...SKIP\n1 passed; 1 skipped; 0 failed.\n").as_deref(), Some("V=1"));
        assert_eq!(test_output("test\n+- run test stderr\nOLA\nfailed command: /x\n\n").as_deref(), Some("OLA"));
    }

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
        let tc = Toolchain {
            root: PathBuf::from("/opt/toolchain"),
            zig: PathBuf::from("/opt/toolchain/zig-0.17.1/zig"),
            zls: PathBuf::from("/opt/toolchain/zls-0.17.1/zls"),
        };
        let zr = ZigRun {
            status: Some(ExitStatus::from_raw(1 << 8)),
            stderr: "saida desconhecida sem formato de erro nem de teste\n".into(),
            timed_out: false,
            output_limit: false,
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
        assert!(!out.diagnostics_parsed);
        assert_eq!(out.diagnostics.len(), 1);
        assert_eq!(out.diagnostics[0].file, "/proj/t.zig");
        assert!(out.diagnostics[0].message.contains("zig saiu com"));
    }

    #[test]
    fn resumo_do_build_diz_se_algo_foi_compilado() {
        let avisa = |stderr: &str| split_build_summary(stderr).1.and_then(build_warning);
        let vazio = "Build Summary: 1/1 steps succeeded\ninstall success\n\n";
        assert_eq!(avisa(vazio), Some(NOTHING_COMPILED));
        let copia = "oi\nBuild Summary: 2/2 steps succeeded\ninstall success\n\
            +- install generated to compile a.txt success\n";
        assert_eq!(split_build_summary(copia).0, "oi\n");
        assert_eq!(avisa(copia), Some(NOTHING_COMPILED));
        let cache = "Build Summary: 3/3 steps succeeded\ninstall success\n\
            +- install x cached\n   +- compile exe x debug native cached 7ms\n";
        assert_eq!(avisa(cache), None);
        // Sem resumo não há como saber: não avisa.
        assert_eq!(split_build_summary("qualquer coisa\n"), ("qualquer coisa\n", None));
    }

    /// Resumos reais do `zig build test --summary all` e do `zig test`.
    #[test]
    fn aviso_de_nenhum_teste_rodado() {
        let compila = "   +- compile test debug native success 965ms MaxRSS:154M\n";
        let resumo = |contagem: &str, passos: &str| {
            format!("Build Summary: 3/3 steps succeeded{contagem}\ntest success\n{passos}")
        };
        let sem_testes = resumo("", &format!("+- run test success 5ms MaxRSS:5M\n{compila}"));
        assert_eq!(project_test_warning(&sem_testes, ""), Some(NO_TESTS));
        // Executor próprio: o Zig não conta os testes.
        assert_eq!(project_test_warning(&sem_testes, ".test_runner = .{}"), None);
        let nomeado = resumo("", "+- run test unidade success 6ms\n");
        assert_eq!(project_test_warning(&nomeado, ""), Some(NO_TESTS));

        let pulados = resumo("; 0/1 tests passed (1 skipped)", "+- run test 0 pass, 1 skip (1 total)\n");
        assert_eq!(project_test_warning(&pulados, ""), Some(ALL_SKIPPED));
        let parte = resumo("; 10/12 tests passed (2 skipped)", "+- run test 10 pass, 2 skip (12 total)\n");
        assert_eq!(project_test_warning(&parte, ""), None);

        assert_eq!(project_test_warning(&resumo("", ""), ""), Some(NO_TEST_STEP));
        assert_eq!(project_test_warning(&resumo("", &format!("+- {}", compila.trim_start())), ""), Some(NO_TEST_STEP));
        // Teste de integração: roda um programa ou comando.
        assert_eq!(project_test_warning(&resumo("", "+- run exe integra success 761us\n"), ""), None);
        assert_eq!(project_test_warning(&resumo("", "+- run sh success 1ms\n"), ""), None);

        assert_eq!(single_test_warning("All 0 tests passed.\n"), Some(NO_TESTS));
        assert_eq!(single_test_warning("All 10 tests passed.\n"), None);
        assert_eq!(single_test_warning("1/1 a...SKIP\n0 passed; 1 skipped; 0 failed.\n"), Some(ALL_SKIPPED));
        assert_eq!(single_test_warning("10 passed; 1 skipped; 0 failed.\n"), None);
        assert_eq!(single_test_warning(""), None);
    }

    #[test]
    fn read_stream_bounded_mantem_pequenos_e_corta_pontas_em_utf8() {
        let dir = std::env::temp_dir().join(format!("anvil-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Exatamente 32 KiB: sem corte.
        let exact = dir.join("exact.txt");
        let exact_data = "a".repeat(MAX_STREAM_BYTES);
        std::fs::write(&exact, &exact_data).unwrap();
        assert_eq!(read_stream_bounded(&exact), exact_data);

        // Acima de 32 KiB com caractere UTF-8 de 2 bytes ('é') cruzando as
        // fronteiras de 24 KiB e len - 8 KiB: sem U+FFFD, contagem exata.
        let utf8 = dir.join("utf8.txt");
        let mut bytes = vec![b'x'; STREAM_HEAD_BYTES - 1];
        bytes.extend_from_slice("é".as_bytes());
        bytes.extend(std::iter::repeat_n(b'm', 20_000));
        bytes.extend_from_slice("é".as_bytes());
        bytes.extend(std::iter::repeat_n(b'z', STREAM_TAIL_BYTES - 1));
        let total = bytes.len();
        std::fs::write(&utf8, &bytes).unwrap();

        let out = read_stream_bounded(&utf8);
        assert!(!out.contains('\u{FFFD}'), "não deveria corromper UTF-8");
        assert!(out.starts_with("xxxx"));
        assert!(out.ends_with("zzzz"));
        // 1 byte cortado do 'é' na ponta inicial + 1 byte cortado na final.
        let expected_omitted = total - (STREAM_HEAD_BYTES - 1) - (STREAM_TAIL_BYTES - 1);
        let marker = format!("[... {expected_omitted} bytes omitidos ...]");
        assert!(out.contains(&marker), "marker esperado {marker} em:\n{}", &out[STREAM_HEAD_BYTES - 10..STREAM_HEAD_BYTES + 80]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signal_name_mapeia_comuns_e_numero_para_outros() {
        assert_eq!(signal_name(6), "SIGABRT");
        assert_eq!(signal_name(11), "SIGSEGV");
        assert_eq!(signal_name(4), "SIGILL");
        assert_eq!(signal_name(8), "SIGFPE");
        assert_eq!(signal_name(7), "SIGBUS");
        assert_eq!(signal_name(9), "SIGKILL");
        assert_eq!(signal_name(15), "SIGTERM");
        assert_eq!(signal_name(13), "SIGPIPE");
        assert_eq!(signal_name(10), "10");
        assert_eq!(signal_name(2), "2");
    }

    #[test]
    fn select_executable_cobre_zero_um_varios_e_inexistente() {
        let none: Vec<String> = vec![];
        let one = vec!["app".to_string()];
        let two = vec!["a".to_string(), "b".to_string()];

        assert_eq!(select_executable(&none, None), Ok(None));
        assert_eq!(
            select_executable(&none, Some("x")),
            Err(BinError::NotFound { requested: "x".into(), available: vec![] })
        );
        assert_eq!(select_executable(&one, None), Ok(Some("app".into())));
        assert_eq!(select_executable(&one, Some("app")), Ok(Some("app".into())));
        assert_eq!(
            select_executable(&one, Some("x")),
            Err(BinError::NotFound { requested: "x".into(), available: one.clone() })
        );
        assert_eq!(select_executable(&two, None), Err(BinError::Ambiguous(two.clone())));
        assert_eq!(select_executable(&two, Some("b")), Ok(Some("b".into())));
        assert_eq!(
            select_executable(&two, Some("c")),
            Err(BinError::NotFound { requested: "c".into(), available: two })
        );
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
//! Comandos `build`, `test` e `fmt`: executam o Zig sobre um arquivo .zig
//! e emitem os diagnósticos como JSON em stdout.
//!
//! A lógica fica em `execute`, `fmt` e `run_exe`, reutilizada também pelo
//! servidor MCP; `run` é apenas o wrapper do CLI (mensagens e códigos de saída).

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::diagnostics::{self, Diagnostic};
use crate::toolchain::Toolchain;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Build,
    Test,
}

impl Mode {
    fn zig_subcommand(self) -> &'static str {
        match self {
            Mode::Build => "build-exe",
            Mode::Test => "test",
        }
    }

    fn success_message(self) -> &'static str {
        match self {
            Mode::Build => "Compilação concluída.",
            Mode::Test => "Todos os testes passaram.",
        }
    }
}

/// Erros que impedem a execução (antes ou durante a chamada do Zig).
#[derive(Debug)]
pub enum RunError {
    /// O argumento não aponta para um arquivo existente.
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
    Executed(ExecReport),
}

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Canonicaliza o argumento e garante que aponta para um arquivo existente.
fn resolve_file(file_arg: &str) -> Result<PathBuf, RunError> {
    match std::fs::canonicalize(file_arg) {
        Ok(p) if p.is_file() => Ok(p),
        _ => Err(RunError::FileNotFound(file_arg.to_string())),
    }
}

/// Diretório temporário único para caches e binário, para não deixar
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

/// O Zig reporta caminhos relativos ao cwd da execução (pasta do arquivo);
/// tornamos absolutos para o JSON ser estável.
fn absolutize(diags: &mut [Diagnostic], base: &Path) {
    for d in diags {
        let p = Path::new(&d.file);
        if p.is_relative() {
            d.file = base.join(p).display().to_string();
        }
    }
}

/// Executa o Zig com caches e binário emitido em diretório temporário.
fn run_zig(mode: Mode, tc: &Toolchain, file: &Path, work: &Path) -> std::io::Result<Output> {
    Command::new(&tc.zig)
        .arg(mode.zig_subcommand())
        .arg(file)
        .args(["--color", "off"])
        .arg("--cache-dir")
        .arg(work.join("cache"))
        .arg("--global-cache-dir")
        .arg(work.join("global-cache"))
        // -femit-bin tem valor opcional: precisa da forma anexada com '='.
        .arg(format!("-femit-bin={}", work.join("out").display()))
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .output()
}

/// Converte a saída do Zig em `RunOutcome` (diagnósticos estruturados).
fn outcome_from_output(output: Output, mode: Mode, tc: &Toolchain, file: &Path) -> RunOutcome {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        return RunOutcome { success: true, diagnostics: Vec::new(), stderr };
    }

    let mut diags = diagnostics::parse_compile_errors(&stderr);
    if mode == Mode::Test {
        diags.extend(diagnostics::parse_test_failures(
            &stderr,
            &file.display().to_string(),
            &tc.root.display().to_string(),
        ));
    }
    absolutize(&mut diags, file.parent().unwrap_or(Path::new(".")));
    if diags.is_empty() {
        // Falha sem diagnóstico localizável: ainda assim emitimos um registro.
        diags.push(Diagnostic {
            file: file.display().to_string(),
            line: 1,
            column: 1,
            message: format!("zig saiu com {}", output.status),
        });
    }
    RunOutcome { success: false, diagnostics: diags, stderr }
}

/// Executa o Zig sobre `file_arg` e devolve os diagnósticos estruturados.
/// Não imprime nada nem define código de saída: quem chama decide.
pub fn execute(mode: Mode, tc: &Toolchain, file_arg: &str) -> Result<RunOutcome, RunError> {
    let file = resolve_file(file_arg)?;
    let work = temp_workdir()?;
    let result = run_zig(mode, tc, &file, &work);
    let _ = std::fs::remove_dir_all(&work);
    let output = result
        .map_err(|e| RunError::Io(format!("Falha ao executar {}: {e}", tc.zig.display())))?;
    Ok(outcome_from_output(output, mode, tc, &file))
}

/// Formata `file_arg` no lugar com `zig fmt`. Erros de sintaxe viram
/// diagnósticos; o stdout do Zig lista os arquivos reescritos.
pub fn fmt(tc: &Toolchain, file_arg: &str) -> Result<FmtOutcome, RunError> {
    let file = resolve_file(file_arg)?;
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
        });
    }
    Ok(FmtOutcome { success: false, changed: false, diagnostics: diags })
}

/// Roda o binário com stdout/stderr redirecionados a arquivos temporários
/// (evita deadlock de pipe cheio) e espera com tempo limite, matando o
/// processo se ele estourar o prazo.
fn exec_with_timeout(
    bin: &Path,
    cwd: &Path,
    timeout: Duration,
    work: &Path,
) -> std::io::Result<ExecReport> {
    let out_path = work.join("run-stdout");
    let err_path = work.join("run-stderr");
    let mut child = Command::new(bin)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(&out_path)?))
        .stderr(Stdio::from(std::fs::File::create(&err_path)?))
        .spawn()?;

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break Some(status),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };

    let read_lossy = |p: &Path| -> std::io::Result<String> {
        Ok(String::from_utf8_lossy(&std::fs::read(p)?).into_owned())
    };
    Ok(ExecReport {
        exit_code: status.and_then(|s| s.code()),
        stdout: read_lossy(&out_path)?,
        stderr: read_lossy(&err_path)?,
        timed_out,
    })
}

/// Compila `file_arg` e, se a compilação passar, roda o binário com tempo
/// limite e saída capturada. O tempo limite vale para a execução do
/// programa, não para a compilação.
pub fn run_exe(
    tc: &Toolchain,
    file_arg: &str,
    timeout: Duration,
) -> Result<RunExeOutcome, RunError> {
    let file = resolve_file(file_arg)?;
    let work = temp_workdir()?;

    let output = match run_zig(Mode::Build, tc, &file, &work) {
        Ok(output) => output,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&work);
            return Err(RunError::Io(format!("Falha ao executar {}: {e}", tc.zig.display())));
        }
    };
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&work);
        return Ok(RunExeOutcome::CompileFailed(outcome_from_output(
            output,
            Mode::Build,
            tc,
            &file,
        )));
    }

    let report = exec_with_timeout(
        &work.join("out"),
        file.parent().unwrap_or(Path::new(".")),
        timeout,
        &work,
    );
    let _ = std::fs::remove_dir_all(&work);
    let report = report
        .map_err(|e| RunError::Io(format!("Falha ao executar o binário compilado: {e}")))?;
    Ok(RunExeOutcome::Executed(report))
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
pub fn run(mode: Mode, file_arg: &str) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };

    let outcome = match execute(mode, &tc, file_arg) {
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
        println!("[]");
        eprintln!("{}", mode.success_message());
        return ExitCode::SUCCESS;
    }

    match serde_json::to_string_pretty(&outcome.diagnostics) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("Falha ao serializar diagnósticos: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::FAILURE
}
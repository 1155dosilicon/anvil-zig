//! anvil-zig: ferramenta de apoio ao desenvolvimento Zig (somente Linux).

/// Substitui o `println!` da std, que entra em pânico quando quem lê fecha a
/// saída antes do fim (`anvil-zig cards | head`). Vale nos módulos abaixo.
macro_rules! println {
    ($($arg:tt)*) => { crate::write_stdout(format_args!("{}\n", format_args!($($arg)*))) };
}
macro_rules! print {
    ($($arg:tt)*) => { crate::write_stdout(format_args!($($arg)*)) };
}
macro_rules! eprintln {
    ($($arg:tt)*) => { crate::write_stderr(format_args!("{}\n", format_args!($($arg)*))) };
}
macro_rules! eprint {
    ($($arg:tt)*) => { crate::write_stderr(format_args!($($arg)*)) };
}

mod cache;
mod cards;
mod diagnostics;
mod doctor;
mod langref;
mod lsp;
mod mcp;
mod notes;
mod project;
mod runner;
mod scan;
mod search;
mod toolchain;
mod update;

use std::process::ExitCode;

use runner::Mode;

/// Escreve no stdout ignorando só a saída fechada pelo leitor; outra falha
/// (ex.: disco cheio) continua sendo erro, para não perder o resultado calado.
fn write_stdout(args: std::fmt::Arguments<'_>) {
    use std::io::Write;
    if let Err(e) = std::io::stdout().write_fmt(args) {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            panic!("falha ao escrever no stdout: {e}");
        }
    }
}

/// Escreve no stderr; se nem ele funciona, não há onde avisar.
fn write_stderr(args: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = std::io::stderr().write_fmt(args);
}

const USAGE: &str = "\
Uso: anvil-zig <comando>
Comandos:
  help, --version    Mostra esta ajuda ou a versão do anvil-zig
  doctor             Verifica a toolchain e mostra versão e caminho do Zig e do ZLS
  build <arquivo.zig|pasta|build.zig> [--single] [--libc] [--timeout-ms N]
                       Compila (build-exe solto, ou zig build em projeto) e mostra JSON
  test <arquivo.zig|pasta|build.zig> [--single] [--libc] [--timeout-ms N]
                       Roda os testes (zig test solto, ou zig build test em projeto)
  run <arquivo.zig|pasta> [--single] [--libc] [--bin NOME] [-- argumentos]
                       Compila e executa no terminal herdando stdin/stdout/stderr
                       Opções de build, test e run: --optimize debug|safe|fast|small,
                       --target ALVO, -Dnome=valor (projeto); --step PASSO (só build),
                       --filter TEXTO (só test)
  search <nome>        Procura declarações pub pelo nome exato na biblioteca padrão
  members <tipo> [--grep <termo>]
                       Lista campos, funções e tipos de um tipo/namespace da std via ZLS
  scan <arquivo.zig|pasta>
                       Varre código Zig em busca de APIs removidas e sintaxes antigas (JSON)
  fmt <arquivo.zig>    Formata o arquivo no lugar com zig fmt
  langref <termo>      Procura um termo na referência da linguagem e mostra os trechos
  cards [--grep <termo>]
                       Lista as fichas de migração 'antes -> agora' do Zig 0.17.1
  notes <termo>        Procura um termo nas notas de versão oficiais (0.15.1 a 0.17.0)
  update [--apply]     Compara com a estável mais nova do Zig; --apply baixa, confere
                       o sha256, instala ao lado da atual e lista as fichas vencidas
  mcp                Servidor MCP por stdio (JSON-RPC): zig_doctor, zig_build, zig_test,
                     zig_fmt, zig_run, zig_search, zig_members, zig_scan, zig_langref,
                     zig_cards, zig_notes, zig_hover, zig_definition, zig_references,
                     zig_rename";

fn usage() {
    eprintln!("{USAGE}");
}

/// Lê em `flags` a opção de compilação em `args[i]`, se for uma: devolve
/// quantos argumentos ela ocupa (0 se não for).
fn take_build_flag(args: &[String], i: usize, flags: &mut runner::BuildFlags) -> Result<usize, String> {
    let arg = args[i].as_str();
    if arg.len() > 2 && arg.starts_with("-D") {
        flags.defines.push(arg.to_string());
        return Ok(1);
    }
    let slot = match arg {
        "--optimize" => &mut flags.optimize,
        "--target" => &mut flags.target,
        "--step" => &mut flags.step,
        "--filter" => &mut flags.filter,
        _ => return Ok(0),
    };
    let val = args.get(i + 1).ok_or_else(|| format!("Falta o valor de {arg}."))?;
    *slot = Some(val.clone());
    Ok(2)
}

/// Interpreta os argumentos de build/test: um caminho (arquivo, pasta ou
/// build.zig) e as flags opcionais --single, --libc e --timeout-ms N (1..=600000).
fn parse_build_args(args: &[String]) -> Result<(String, runner::Options), String> {
    let mut path: Option<String> = None;
    let mut single = false;
    let mut libc = false;
    let mut timeout_ms: Option<u64> = None;
    let mut flags = runner::BuildFlags::default();
    let mut i = 0;
    while i < args.len() {
        let used = take_build_flag(args, i, &mut flags)?;
        if used > 0 {
            i += used;
            continue;
        }
        match args[i].as_str() {
            "--single" => {
                single = true;
                i += 1;
            }
            "--libc" => {
                libc = true;
                i += 1;
            }
            "--timeout-ms" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta o valor de --timeout-ms.".to_string())?;
                timeout_ms = Some(parse_timeout(val)?);
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("Opção desconhecida: {other}"));
            }
            other => {
                if path.is_some() {
                    return Err("Esperava apenas um caminho (arquivo, pasta ou build.zig).".to_string());
                }
                path = Some(other.to_string());
                i += 1;
            }
        }
    }
    let path = path.ok_or_else(|| "Falta o caminho (arquivo .zig, pasta do projeto ou build.zig).".to_string())?;
    Ok((
        path,
        runner::Options {
            single,
            libc,
            timeout: timeout_ms.map(std::time::Duration::from_millis),
            flags,
        },
    ))
}

/// Interpreta os argumentos de `run`: `<alvo>`, `--single`, `--libc`, `--bin NOME` e
/// argumentos do programa após `--`.
fn parse_run_args(args: &[String]) -> Result<(String, runner::CliRunOptions), String> {
    let (head, prog_args) = match args.iter().position(|a| a == "--") {
        Some(pos) => (&args[..pos], args[pos + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let mut path: Option<String> = None;
    let mut single = false;
    let mut libc = false;
    let mut bin: Option<String> = None;
    let mut i = 0;
    let mut flags = runner::BuildFlags::default();
    while i < head.len() {
        let used = take_build_flag(head, i, &mut flags)?;
        if used > 0 {
            i += used;
            continue;
        }
        match head[i].as_str() {
            "--single" => {
                single = true;
                i += 1;
            }
            "--libc" => {
                libc = true;
                i += 1;
            }
            "--bin" => {
                let val = head
                    .get(i + 1)
                    .ok_or_else(|| "Falta o nome de --bin.".to_string())?;
                bin = Some(val.clone());
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("Opção desconhecida: {other}"));
            }
            other => {
                if path.is_some() {
                    return Err(
                        "Esperava apenas um caminho (use -- antes dos argumentos do programa)."
                            .to_string(),
                    );
                }
                path = Some(other.to_string());
                i += 1;
            }
        }
    }
    let path = path.ok_or_else(|| {
        "Falta o caminho (arquivo .zig, pasta do projeto ou build.zig).".to_string()
    })?;
    if flags.step.is_some() || flags.filter.is_some() {
        return Err("--step só vale no build e --filter só no test.".to_string());
    }
    Ok((path, runner::CliRunOptions { single, libc, bin, args: prog_args, flags }))
}

/// Interpreta os argumentos de `members`: `<tipo>` e a opção opcional `--grep <termo>`.
fn parse_members_args(args: &[String]) -> Result<(String, Option<String>), String> {
    let mut ty: Option<String> = None;
    let mut grep: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--grep" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta o termo de --grep.".to_string())?;
                grep = Some(val.clone());
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("Opção desconhecida: {other}"));
            }
            other => {
                if ty.is_some() {
                    return Err("Esperava apenas um tipo.".to_string());
                }
                ty = Some(other.to_string());
                i += 1;
            }
        }
    }
    let ty = ty.ok_or_else(|| "Uso: anvil-zig members <tipo> [--grep <termo>]".to_string())?;
    Ok((ty, grep))
}

/// Interpreta os argumentos de `cards`: nenhum argumento ou `--grep <termo>`.
fn parse_cards_args(args: &[String]) -> Result<Option<String>, String> {
    if args.is_empty() {
        return Ok(None);
    }
    if args.len() == 2 && args[0] == "--grep" {
        if args[1].trim().is_empty() {
            return Err("O termo de --grep não pode ser vazio.".to_string());
        }
        return Ok(Some(args[1].clone()));
    }
    Err("Uso: anvil-zig cards [--grep <termo>]".to_string())
}

/// Valida um tempo limite em ms: inteiro em 1..=600000.
fn parse_timeout(val: &str) -> Result<u64, String> {
    let ms: u64 = val
        .parse()
        .map_err(|_| format!("--timeout-ms inválido: {val} (esperava inteiro em milissegundos)"))?;
    if ms == 0 || ms > runner::MAX_BUILD_TIMEOUT_MS {
        return Err(format!(
            "--timeout-ms fora da faixa 1–{}: {ms}",
            runner::MAX_BUILD_TIMEOUT_MS
        ));
    }
    Ok(ms)
}

fn main() -> ExitCode {
    let parsed: Result<Vec<String>, _> =
        std::env::args_os().skip(1).map(|a| a.into_string()).collect();
    let args = match parsed {
        Ok(args) => args,
        Err(bad) => {
            eprintln!("Argumento não é UTF-8 válido: {}", bad.to_string_lossy());
            return ExitCode::from(2);
        }
    };
    // Depois de `--` os argumentos são do programa executado por `run`.
    let own_args = args.iter().take_while(|a| *a != "--");
    if args.first().is_some_and(|a| a == "help")
        || own_args.into_iter().any(|a| a == "--help" || a == "-h")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("anvil-zig {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("doctor") => doctor::run(),
        Some(cmd @ ("build" | "test")) => {
            let mode = if cmd == "build" { Mode::Build } else { Mode::Test };
            match parse_build_args(&args[1..]) {
                Ok((_, opts)) if mode == Mode::Build && opts.flags.filter.is_some()
                    || mode == Mode::Test && opts.flags.step.is_some() =>
                {
                    eprintln!("--step só vale no build e --filter só no test.");
                    ExitCode::from(2)
                }
                Ok((path, opts)) => runner::run(mode, &path, opts),
                Err(msg) => {
                    eprintln!("{msg}");
                    usage();
                    ExitCode::from(2)
                }
            }
        }
        Some("run") => match parse_run_args(&args[1..]) {
            Ok((path, opts)) => runner::run_cli(&path, opts),
            Err(msg) => {
                eprintln!("{msg}");
                usage();
                ExitCode::from(2)
            }
        },
        Some("search") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig search <nome>");
                return ExitCode::from(2);
            }
            search::run(&args[1])
        }
        Some("members") => match parse_members_args(&args[1..]) {
            Ok((ty, grep)) => lsp::run_members(&ty, grep.as_deref()),
            Err(msg) => {
                eprintln!("{msg}");
                ExitCode::from(2)
            }
        },
        Some("scan") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig scan <arquivo.zig|pasta>");
                return ExitCode::from(2);
            }
            scan::run(&args[1])
        }
        Some("fmt") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig fmt <arquivo.zig>");
                return ExitCode::from(2);
            }
            runner::run_fmt(&args[1])
        }
        Some("langref") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig langref <termo>");
                return ExitCode::from(2);
            }
            langref::run(&args[1])
        }
        Some("cards") => match parse_cards_args(&args[1..]) {
            Ok(grep) => cards::run(grep.as_deref()),
            Err(msg) => {
                eprintln!("{msg}");
                ExitCode::from(2)
            }
        },
        Some("notes") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig notes <termo>");
                return ExitCode::from(2);
            }
            notes::run(&args[1])
        }
        Some("update") => {
            if args.len() > 2 || (args.len() == 2 && args[1] != "--apply") {
                eprintln!("Uso: anvil-zig update [--apply]");
                return ExitCode::from(2);
            }
            update::run(args.len() == 2)
        }
        Some("mcp") => {
            if args.len() != 1 {
                eprintln!("Uso: anvil-zig mcp");
                return ExitCode::from(2);
            }
            mcp::serve()
        }
        Some(other) => {
            eprintln!("Comando desconhecido: {other}");
            usage();
            ExitCode::from(2)
        }
        None => {
            usage();
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn parse_run_args_separa_opcoes_e_argumentos_apos_traco_duplo() {
        let (path, opts) = parse_run_args(&s(&["proj", "--bin", "app", "--", "--help", "--single"])).unwrap();
        assert_eq!(path, "proj");
        assert!(!opts.single);
        assert_eq!(opts.bin.as_deref(), Some("app"));
        assert_eq!(opts.args, s(&["--help", "--single"]));

        let (path, opts) = parse_run_args(&s(&["--single", "a.zig"])).unwrap();
        assert_eq!(path, "a.zig");
        assert!(opts.single && !opts.libc);
        assert!(parse_run_args(&s(&["a.zig", "--libc"])).unwrap().1.libc);
        assert!(parse_build_args(&s(&["--libc", "a.zig"])).unwrap().1.libc);
        assert!(opts.bin.is_none());
        assert!(opts.args.is_empty());

        assert!(parse_run_args(&s(&[])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bin"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bin", "--", "x"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bogus"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "b.zig"])).is_err());
    }
}

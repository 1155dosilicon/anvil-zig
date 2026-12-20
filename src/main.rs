//! anvil-zig: ferramenta de apoio ao desenvolvimento Zig (somente Linux).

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

fn usage() {
    eprintln!("Uso: anvil-zig <comando>");
    eprintln!("Comandos:");
    eprintln!("  doctor             Verifica a toolchain e mostra versão e caminho do Zig e do ZLS");
    eprintln!("  build <arquivo.zig|pasta|build.zig> [--single] [--timeout-ms N]");
    eprintln!("                       Compila (build-exe solto, ou zig build em projeto) e mostra JSON");
    eprintln!("  test <arquivo.zig|pasta|build.zig> [--single] [--timeout-ms N]");
    eprintln!("                       Roda os testes (zig test solto, ou zig build test em projeto)");
    eprintln!("  run <arquivo.zig|pasta> [--single] [--bin NOME] [-- argumentos]");
    eprintln!("                       Compila e executa no terminal herdando stdin/stdout/stderr");
    eprintln!("  search <nome>        Procura declarações pub pelo nome exato na biblioteca padrão");
    eprintln!("  members <tipo> [--grep <termo>]");
    eprintln!("                       Lista campos, funções e tipos de um tipo/namespace da std via ZLS");
    eprintln!("  scan <arquivo.zig|pasta>");
    eprintln!("                       Varre código Zig em busca de APIs removidas e sintaxes antigas (JSON)");
    eprintln!("  fmt <arquivo.zig>    Formata o arquivo no lugar com zig fmt");
    eprintln!("  langref <termo>      Procura um termo na referência da linguagem e mostra os trechos");
    eprintln!("  cards [--grep <termo>]");
    eprintln!("                       Lista as fichas de migração 'antes -> agora' do Zig 0.17.1");
    eprintln!("  notes <termo>        Procura um termo nas notas de versão oficiais (0.15.1 a 0.17.0)");
    eprintln!("  update [--apply]     Compara com a estável mais nova do Zig; --apply baixa, confere");
    eprintln!("                       o sha256, instala ao lado da atual e lista as fichas vencidas");
    eprintln!("  mcp                Servidor MCP por stdio (JSON-RPC): zig_doctor, zig_build, zig_test,");
    eprintln!("                     zig_fmt, zig_run, zig_search, zig_members, zig_scan, zig_langref,");
    eprintln!("                     zig_cards, zig_notes, zig_hover");
}

/// Interpreta os argumentos de build/test: um caminho (arquivo, pasta ou
/// build.zig) e as flags opcionais --single e --timeout-ms N (1..=600000).
fn parse_build_args(args: &[String]) -> Result<(String, runner::Options), String> {
    let mut path: Option<String> = None;
    let mut single = false;
    let mut timeout_ms: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--single" => {
                single = true;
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
            timeout: timeout_ms.map(std::time::Duration::from_millis),
        },
    ))
}

/// Interpreta os argumentos de `run`: `<alvo>`, `--single`, `--bin NOME` e
/// argumentos do programa após `--`.
fn parse_run_args(args: &[String]) -> Result<(String, runner::CliRunOptions), String> {
    let (head, prog_args) = match args.iter().position(|a| a == "--") {
        Some(pos) => (&args[..pos], args[pos + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let mut path: Option<String> = None;
    let mut single = false;
    let mut bin: Option<String> = None;
    let mut i = 0;
    while i < head.len() {
        match head[i].as_str() {
            "--single" => {
                single = true;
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
    Ok((path, runner::CliRunOptions { single, bin, args: prog_args }))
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") => doctor::run(),
        Some(cmd @ ("build" | "test")) => {
            let mode = if cmd == "build" { Mode::Build } else { Mode::Test };
            match parse_build_args(&args[1..]) {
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
        assert!(opts.single);
        assert!(opts.bin.is_none());
        assert!(opts.args.is_empty());

        assert!(parse_run_args(&s(&[])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bin"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bin", "--", "x"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "--bogus"])).is_err());
        assert!(parse_run_args(&s(&["a.zig", "b.zig"])).is_err());
    }
}

//! anvil-zig: ferramenta de apoio ao desenvolvimento Zig (somente Linux).

mod cards;
mod diagnostics;
mod doctor;
mod langref;
mod lsp;
mod mcp;
mod notes;
mod runner;
mod search;
mod toolchain;
mod update;

use std::process::ExitCode;

use runner::Mode;

fn usage() {
    eprintln!("Uso: anvil-zig <comando>");
    eprintln!("Comandos:");
    eprintln!("  doctor             Verifica a toolchain e mostra versão e caminho do Zig e do ZLS");
    eprintln!("  build <arquivo.zig>  Compila o arquivo e mostra os erros como JSON");
    eprintln!("  test <arquivo.zig>   Roda os testes do arquivo e mostra os erros como JSON");
    eprintln!("  search <nome>        Procura declarações pub pelo nome exato na biblioteca padrão");
    eprintln!("  fmt <arquivo.zig>    Formata o arquivo no lugar com zig fmt");
    eprintln!("  langref <termo>      Procura um termo na referência da linguagem e mostra os trechos");
    eprintln!("  cards                Lista as fichas de migração 'antes -> agora' do Zig 0.17.1");
    eprintln!("  notes <termo>        Procura um termo nas notas de versão oficiais (0.15.1 a 0.17.0)");
    eprintln!("  update [--apply]     Compara com a estável mais nova do Zig; --apply baixa, confere");
    eprintln!("                       o sha256, instala ao lado da atual e lista as fichas vencidas");
    eprintln!("  mcp                Servidor MCP por stdio (JSON-RPC): zig_doctor, zig_build, zig_test,");
    eprintln!("                     zig_fmt, zig_run, zig_search, zig_langref, zig_cards, zig_notes, zig_hover");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") => doctor::run(),
        Some(cmd @ ("build" | "test")) => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig {cmd} <arquivo.zig>");
                return ExitCode::from(2);
            }
            let mode = if cmd == "build" { Mode::Build } else { Mode::Test };
            runner::run(mode, &args[1])
        }
        Some("search") => {
            if args.len() != 2 {
                eprintln!("Uso: anvil-zig search <nome>");
                return ExitCode::from(2);
            }
            search::run(&args[1])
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
        Some("cards") => {
            if args.len() != 1 {
                eprintln!("Uso: anvil-zig cards");
                return ExitCode::from(2);
            }
            cards::run()
        }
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

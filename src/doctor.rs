//! Comando `doctor`: verifica a toolchain e mostra versão e caminho do Zig e do ZLS.

use std::path::Path;
use std::process::{Command, ExitCode};

use crate::toolchain::{Toolchain, EXIT_NO_TOOLCHAIN};

/// Informação de um binário da toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryInfo {
    pub name: &'static str,
    pub version: String,
    pub path: String,
}

/// Erros possíveis ao inspecionar a toolchain.
#[derive(Debug)]
pub enum DoctorError {
    /// Binários ausentes: o programa deve sair com o código 37 (D4).
    /// Os caminhos são reportados por `Toolchain::require`.
    Missing,
    /// O binário existe, mas falhou ao ser executado.
    Run { path: String, reason: String },
}

/// Consulta a versão de um binário (`zig version` / `zls --version`).
fn query_version(path: &Path, arg: &str) -> Result<String, DoctorError> {
    let output = Command::new(path).arg(arg).output().map_err(|e| DoctorError::Run {
        path: path.display().to_string(),
        reason: e.to_string(),
    })?;
    if !output.status.success() {
        return Err(DoctorError::Run {
            path: path.display().to_string(),
            reason: format!("saiu com código {}", output.status),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Inspeciona a toolchain e devolve as informações do Zig e do ZLS.
pub fn inspect(tc: &Toolchain) -> Result<Vec<BinaryInfo>, DoctorError> {
    let missing = tc.missing();
    if !missing.is_empty() {
        return Err(DoctorError::Missing);
    }
    Ok(vec![
        BinaryInfo {
            name: "Zig",
            version: query_version(&tc.zig, "version")?,
            path: tc.zig.display().to_string(),
        },
        BinaryInfo {
            name: "ZLS",
            version: query_version(&tc.zls, "--version")?,
            path: tc.zls.display().to_string(),
        },
    ])
}

/// Monta o texto do relatório em português. Se as versões de Zig e ZLS
/// diferem, acrescenta um aviso (sem falhar): o ZLS pode não acompanhar a
/// biblioteca padrão do Zig.
pub fn format_report(infos: &[BinaryInfo]) -> String {
    let mut out = String::new();
    for info in infos {
        out.push_str(&format!("{} {}\n", info.name, info.version));
        out.push_str(&format!("  caminho: {}\n", info.path));
    }
    let zig = infos.iter().find(|i| i.name == "Zig");
    let zls = infos.iter().find(|i| i.name == "ZLS");
    if let (Some(z), Some(l)) = (zig, zls) {
        if z.version != l.version {
            out.push_str(&format!(
                "aviso: versões diferentes — Zig {} e ZLS {}; o ZLS pode não acompanhar a std do Zig.\n",
                z.version, l.version
            ));
        }
    }
    out
}

/// Ponto de entrada do comando `doctor`.
pub fn run() -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    match inspect(&tc) {
        Ok(infos) => {
            print!("{}", format_report(&infos));
            ExitCode::SUCCESS
        }
        Err(DoctorError::Missing) => {
            // A verificação normalmente ocorre em Toolchain::require; a mensagem
            // já foi impressa lá.
            ExitCode::from(EXIT_NO_TOOLCHAIN)
        }
        Err(DoctorError::Run { path, reason }) => {
            eprintln!("Falha ao executar {path}: {reason}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_report_shows_version_and_path() {
        let infos = vec![
            BinaryInfo {
                name: "Zig",
                version: "0.17.1".into(),
                path: "/tc/zig-0.17.1/zig".into(),
            },
            BinaryInfo {
                name: "ZLS",
                version: "0.17.1".into(),
                path: "/tc/zls-0.17.1/zls".into(),
            },
        ];
        let texto = format_report(&infos);
        assert!(texto.contains("Zig 0.17.1"));
        assert!(texto.contains("caminho: /tc/zig-0.17.1/zig"));
        assert!(texto.contains("ZLS 0.17.1"));
        assert!(texto.contains("caminho: /tc/zls-0.17.1/zls"));
    }

    #[test]
    fn inspect_reports_missing_binaries() {
        let tc = Toolchain::resolve(Some(Path::new("/nao-existe-anvil")), Path::new("/"));
        match inspect(&tc) {
            Err(DoctorError::Missing) => {}
            other => panic!("esperava Missing, veio {other:?}"),
        }
    }

    #[test]
    fn format_report_avisa_versoes_diferentes_sem_falhar() {
        let infos = vec![
            BinaryInfo { name: "Zig", version: "0.17.1".into(), path: "/tc/zig-0.17.1/zig".into() },
            BinaryInfo { name: "ZLS", version: "0.16.0".into(), path: "/tc/zls-0.16.0/zls".into() },
        ];
        let texto = format_report(&infos);
        assert!(texto.contains("aviso"), "{texto}");
        assert!(texto.contains("0.17.1") && texto.contains("0.16.0"));
        // Versões iguais: nenhum aviso.
        let iguais = vec![
            BinaryInfo { name: "Zig", version: "0.17.1".into(), path: "/z".into() },
            BinaryInfo { name: "ZLS", version: "0.17.1".into(), path: "/l".into() },
        ];
        assert!(!format_report(&iguais).contains("aviso"));
    }
}

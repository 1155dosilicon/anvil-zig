//! Localização da toolchain Zig/ZLS.
//!
//! Por padrão a toolchain fica em `<diretório atual>/toolchain`; a variável
//! de ambiente `ANVIL_ZIG_HOME` substitui essa pasta por outra.

use std::path::{Path, PathBuf};

/// Nome da pasta do Zig dentro da toolchain.
pub const ZIG_DIR: &str = "zig-0.17.1";
/// Nome da pasta do ZLS dentro da toolchain.
pub const ZLS_DIR: &str = "zls-0.17.1";
/// Código de saída quando a toolchain não está disponível (decisão D4).
pub const EXIT_NO_TOOLCHAIN: u8 = 37;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    pub root: PathBuf,
    pub zig: PathBuf,
    pub zls: PathBuf,
}

impl Toolchain {
    /// Resolve os caminhos a partir de um `ANVIL_ZIG_HOME` opcional e de um
    /// diretório base (usado quando a variável não está definida).
    pub fn resolve(home: Option<&Path>, base: &Path) -> Self {
        let root = match home {
            Some(home) => home.to_path_buf(),
            None => base.join("toolchain"),
        };
        Self {
            zig: root.join(ZIG_DIR).join("zig"),
            zls: root.join(ZLS_DIR).join("zls"),
            root,
        }
    }

    /// Resolve usando o ambiente real do processo.
    pub fn from_env() -> Self {
        let home = std::env::var_os("ANVIL_ZIG_HOME").map(PathBuf::from);
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::resolve(home.as_deref(), &base)
    }

    /// Caminhos esperados que não existem como arquivo.
    pub fn missing(&self) -> Vec<&Path> {
        [self.zig.as_path(), self.zls.as_path()]
            .into_iter()
            .filter(|p| !p.is_file())
            .collect()
    }

    /// Mensagem em português descrevendo os binários ausentes,
    /// ou `None` quando a toolchain está completa.
    pub fn missing_report(&self) -> Option<String> {
        let missing = self.missing();
        if missing.is_empty() {
            return None;
        }
        let mut msg = String::from("Toolchain não encontrada. Binários ausentes:\n");
        for p in missing {
            msg.push_str(&format!("  - {}\n", p.display()));
        }
        msg.push_str(
            "Instale a toolchain em ./toolchain ou aponte ANVIL_ZIG_HOME para a pasta que a contém.",
        );
        Some(msg)
    }

    /// Resolve a toolchain do ambiente e, se faltar algum binário, imprime a
    /// mensagem em português e devolve o código de saída 37 (D4).
    pub fn require() -> Result<Self, std::process::ExitCode> {
        let tc = Self::from_env();
        match tc.missing_report() {
            None => Ok(tc),
            Some(msg) => {
                eprintln!("{msg}");
                Err(std::process::ExitCode::from(EXIT_NO_TOOLCHAIN))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_uses_base_toolchain_dir_by_default() {
        let tc = Toolchain::resolve(None, Path::new("/proj"));
        assert_eq!(tc.root, Path::new("/proj/toolchain"));
        assert_eq!(tc.zig, Path::new("/proj/toolchain/zig-0.17.1/zig"));
        assert_eq!(tc.zls, Path::new("/proj/toolchain/zls-0.17.1/zls"));
    }

    #[test]
    fn resolve_honors_anvil_zig_home() {
        let tc = Toolchain::resolve(Some(Path::new("/opt/zig-home")), Path::new("/proj"));
        assert_eq!(tc.root, Path::new("/opt/zig-home"));
        assert_eq!(tc.zig, Path::new("/opt/zig-home/zig-0.17.1/zig"));
        assert_eq!(tc.zls, Path::new("/opt/zig-home/zls-0.17.1/zls"));
    }

    #[test]
    fn missing_reports_absent_binaries() {
        let tc = Toolchain::resolve(Some(Path::new("/nao-existe-anvil")), Path::new("/"));
        assert_eq!(tc.missing(), vec![tc.zig.as_path(), tc.zls.as_path()]);
    }
}

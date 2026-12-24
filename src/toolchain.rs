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

/// Converte "X.Y.Z" em componentes numéricos; rejeita qualquer outro formato.
fn parse_version(s: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    parts.iter().map(|p| p.parse::<u64>().ok()).collect()
}

/// Escolhe o diretório `{prefix}-X.Y.Z` de maior versão numérica que tenha o
/// binário `{prefix}` dentro (0.17.10 > 0.17.2). `override_version` fixa uma
/// versão exata, mesmo ausente, para que a falta seja reportada com clareza.
/// Sem nenhuma instalação, devolve o diretório padrão `{prefix}-0.17.1`.
fn select_version_dir(root: &Path, prefix: &str, override_version: Option<&str>, default_dir: &str) -> String {
    if let Some(v) = override_version {
        return format!("{prefix}-{v}");
    }
    let mut best: Option<(Vec<u64>, String)> = None;
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(ver) = name.strip_prefix(&format!("{prefix}-")) else {
                continue;
            };
            let Some(nums) = parse_version(ver) else {
                continue;
            };
            if !entry.path().join(prefix).is_file() {
                continue;
            }
            if best.as_ref().map(|(b, _)| nums > *b).unwrap_or(true) {
                best = Some((nums, name));
            }
        }
    }
    best.map(|(_, name)| name).unwrap_or_else(|| default_dir.to_string())
}

impl Toolchain {
    /// Resolve os caminhos a partir de um `ANVIL_ZIG_HOME` opcional e de um
    /// diretório base. A versão Zig vem de `ANVIL_ZIG_VERSION` (se definida);
    /// caso contrário usa a maior `zig-X.Y.Z` instalada com binário. O ZLS
    /// usa a maior `zls-X.Y.Z` instalada.
    pub fn resolve(home: Option<&Path>, base: &Path) -> Self {
        let version = std::env::var("ANVIL_ZIG_VERSION").ok().filter(|v| !v.is_empty());
        Self::resolve_with_version(home, base, version.as_deref())
    }

    /// Como `resolve`, mas com a versão Zig explícita (testável sem env).
    pub fn resolve_with_version(home: Option<&Path>, base: &Path, version: Option<&str>) -> Self {
        let root = match home {
            Some(home) => home.to_path_buf(),
            None => base.join("toolchain"),
        };
        let zig_dir = select_version_dir(&root, "zig", version, ZIG_DIR);
        let zls_dir = select_version_dir(&root, "zls", None, ZLS_DIR);
        Self {
            zig: root.join(&zig_dir).join("zig"),
            zls: root.join(&zls_dir).join("zls"),
            root,
        }
    }

    /// Resolve usando o ambiente real do processo. Um `ANVIL_ZIG_HOME`
    /// relativo vale a partir da pasta atual e vira absoluto, porque o Zig e o
    /// ZLS são iniciados em outras pastas.
    pub fn from_env() -> Self {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        // Variável vazia conta como não definida.
        let home = std::env::var_os("ANVIL_ZIG_HOME")
            .filter(|home| !home.is_empty())
            .map(|home| base.join(home));
        // O Zig reporta caminhos já sem links simbólicos; com a raiz igual, os
        // frames da std são reconhecidos como da toolchain.
        let home = home.or_else(|| Some(base.join("toolchain")));
        let home = home.map(|h| h.canonicalize().unwrap_or(h));
        Self::resolve(home.as_deref(), &base)
    }

    /// Versão do Zig resolvido, extraída do nome do diretório `zig-X.Y.Z`
    /// (ex.: `0.17.1`). Usada para nomear o marcador de cache pronto por
    /// versão. `"unknown"` se o caminho não seguir o padrão.
    pub fn zig_version(&self) -> String {
        self.zig
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("zig-"))
            .unwrap_or("unknown")
            .to_string()
    }

    /// `zig build --test-timeout` existe a partir do Zig 0.16.
    pub fn supports_test_timeout(&self) -> bool {
        parse_version(&self.zig_version()).is_some_and(|v| v >= vec![0, 16, 0])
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

/// Toolchain dos testes: `$ANVIL_ZIG_HOME` ou `toolchain/` do repositório.
#[cfg(test)]
pub fn test_home() -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    match std::env::var_os("ANVIL_ZIG_HOME").filter(|h| !h.is_empty()) {
        Some(home) => repo.join(home),
        None => repo.join("toolchain"),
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

    /// Cria uma instalação falsa `{prefix}-{ver}/{prefix}` executável.
    fn install(root: &Path, prefix: &str, ver: &str) {
        let d = root.join(format!("{prefix}-{ver}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(prefix), "#!/bin/sh\n").unwrap();
    }

    fn tmp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("anvil-tc-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn escolhe_maior_versao_numericamente() {
        let root = tmp_root("num");
        install(&root, "zig", "0.17.2");
        install(&root, "zig", "0.17.10");
        install(&root, "zig", "0.16.0");
        install(&root, "zls", "0.17.1");
        install(&root, "zls", "0.17.9");
        let tc = Toolchain::resolve_with_version(Some(&root), Path::new("/"), None);
        assert_eq!(tc.zig, root.join("zig-0.17.10/zig"));
        assert_eq!(tc.zls, root.join("zls-0.17.9/zls"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ignora_pasta_sem_binario() {
        let root = tmp_root("nobin");
        // Pasta de versão maior existe, mas sem o binário dentro.
        std::fs::create_dir_all(root.join("zig-0.18.0")).unwrap();
        install(&root, "zig", "0.17.1");
        let tc = Toolchain::resolve_with_version(Some(&root), Path::new("/"), None);
        assert_eq!(tc.zig, root.join("zig-0.17.1/zig"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn versao_fixada_escolhe_exata_e_reporta_ausencia() {
        let root = tmp_root("pin");
        install(&root, "zig", "0.17.1");
        install(&root, "zig", "0.16.0");
        let tc = Toolchain::resolve_with_version(Some(&root), Path::new("/"), Some("0.16.0"));
        assert_eq!(tc.zig, root.join("zig-0.16.0/zig"));
        // Versão fixada que não existe: caminho aponta para ela e falta é clara.
        let tc2 = Toolchain::resolve_with_version(Some(&root), Path::new("/"), Some("0.99.0"));
        assert_eq!(tc2.zig, root.join("zig-0.99.0/zig"));
        let report = tc2.missing_report().unwrap();
        assert!(report.contains("zig-0.99.0/zig"), "{report}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_version_rejeita_formatos_invalidos() {
        assert_eq!(parse_version("0.17.1"), Some(vec![0, 17, 1]));
        assert!(parse_version("0.17").is_none());
        assert!(parse_version("0.17.1-dev").is_none());
        assert!(parse_version("x.y.z").is_none());
        assert!(parse_version("0.17.1.2").is_none());
    }
}

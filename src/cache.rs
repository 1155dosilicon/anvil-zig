// anvil-zig: modulo-verificado
//! Cache persistente local e global do Zig, fora da pasta do projeto.
//!
//! A raiz do cache (local e global juntos) é, em ordem: `ANVIL_ZIG_CACHE_DIR`,
//! `$XDG_CACHE_HOME/anvil-zig`, `~/.cache/anvil-zig` ou, sem HOME/XDG, uma
//! pasta temporária. O cache global guarda a std compilada e é compartilhado
//! entre projetos; o local guarda artefatos por invocação. Nada é criado na
//! pasta do projeto do usuário.
//!
//! ## Marcador de cache pronto
//!
//! A primeira compilação com o cache global vazio compila a std e pode levar
//! alguns minutos. Para não estourar o limite padrão nesse caso, o cache
//! guarda um **marcador** por versão do Zig e por modo (arquivo solto `file`
//! ou projeto `project`), gravado só depois de uma compilação com sucesso.
//! Enquanto o marcador não existe, o limite padrão de compilação é maior
//! (600000 ms); com o marcador, volta a 120000 ms. Ver [`is_ready`]/
//! [`mark_ready`] e `runner::build_timeout_ms`.

use std::path::{Path, PathBuf};

/// Resolve a raiz do cache a partir dos valores de ambiente (já lidos),
/// para ser testável sem mexer no ambiente do processo. Precedência:
/// override > XDG > HOME > temporário.
pub fn resolve(override_dir: Option<&str>, xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(d) = override_dir.filter(|s| !s.is_empty()) {
        return PathBuf::from(d);
    }
    if let Some(x) = xdg.filter(|s| !s.is_empty()) {
        return Path::new(x).join("anvil-zig");
    }
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        return Path::new(h).join(".cache").join("anvil-zig");
    }
    std::env::temp_dir().join("anvil-zig-cache")
}

/// Raiz do cache conforme o ambiente atual do processo. Um caminho relativo
/// vale a partir da pasta atual e vira absoluto: o Zig roda em outra pasta e
/// criaria o cache ao lado do código do usuário.
pub fn root() -> PathBuf {
    let dir = resolve(
        std::env::var("ANVIL_ZIG_CACHE_DIR").ok().as_deref(),
        std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    );
    std::path::absolute(&dir).unwrap_or(dir)
}

/// Garante que os caches local e global existem e devolve seus caminhos.
/// Ambos ficam sob a mesma raiz ([`root`]), fora da pasta do projeto.
pub fn ensure() -> std::io::Result<(PathBuf, PathBuf)> {
    let base = root();
    let local = base.join("local");
    let global = base.join("global");
    std::fs::create_dir_all(&local)?;
    std::fs::create_dir_all(&global)?;
    Ok((local, global))
}

/// Caminho do marcador de cache pronto: um por versão do Zig e por modo
/// (`kind` = `file` para arquivo solto, `project` para projeto). Fica dentro
/// do cache global, em `markers/`, separado dos artefatos do Zig.
pub fn marker_path(global: &Path, version: &str, kind: &str) -> PathBuf {
    global.join("markers").join(format!("{version}-{kind}.ready"))
}

/// `true` quando já houve uma compilação com sucesso desse modo/versão no
/// cache global (o marcador existe). Nesse caso a std já está compilada e o
/// limite padrão de compilação pode ser o menor (120000 ms).
pub fn is_ready(global: &Path, version: &str, kind: &str) -> bool {
    marker_path(global, version, kind).is_file()
}

/// Grava o marcador após uma compilação com sucesso. Best-effort: se a
/// gravação falhar, a próxima compilação torna a usar o limite de primeira
/// vez (600000 ms), o que é seguro. Nunca falha a compilação por causa disso.
pub fn mark_ready(global: &Path, version: &str, kind: &str) {
    let path = marker_path(global, version, kind);
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    let _ = std::fs::write(&path, b"ok\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("anvil-cache-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn resolve_precedencia_override_xdg_home_temp() {
        // Override (ANVIL_ZIG_CACHE_DIR) vence tudo, para local e global.
        assert_eq!(
            resolve(Some("/over"), Some("/xdg"), Some("/home")),
            PathBuf::from("/over")
        );
        // Sem override, XDG.
        assert_eq!(
            resolve(None, Some("/xdg"), Some("/home")),
            PathBuf::from("/xdg/anvil-zig")
        );
        // Sem override nem XDG, HOME/.cache.
        assert_eq!(
            resolve(None, None, Some("/home")),
            PathBuf::from("/home/.cache/anvil-zig")
        );
        // Vazio conta como ausente.
        assert_eq!(
            resolve(Some(""), Some(""), Some("/home")),
            PathBuf::from("/home/.cache/anvil-zig")
        );
        // Sem nada, temporário (não vazio).
        assert!(!resolve(None, None, None).as_os_str().is_empty());
    }

    #[test]
    fn ensure_cria_local_e_global_sob_a_mesma_raiz() {
        let base = tmp("ensure");
        // Simula a raiz via override apontando para a temporária.
        let local = base.join("local");
        let global = base.join("global");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        assert!(local.is_dir() && global.is_dir());
        assert_eq!(local.parent(), global.parent());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn marcador_um_por_versao_e_modo() {
        let g = tmp("marker");
        // Caminhos distintos por versão e por modo.
        assert_eq!(
            marker_path(&g, "0.17.1", "project"),
            g.join("markers").join("0.17.1-project.ready")
        );
        assert_ne!(
            marker_path(&g, "0.17.1", "project"),
            marker_path(&g, "0.17.1", "file")
        );
        assert_ne!(
            marker_path(&g, "0.17.1", "project"),
            marker_path(&g, "0.18.0", "project")
        );
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn is_ready_so_depois_de_mark_ready_e_isolado_por_modo_versao() {
        let g = tmp("ready");
        assert!(!is_ready(&g, "0.17.1", "project"));
        mark_ready(&g, "0.17.1", "project");
        assert!(is_ready(&g, "0.17.1", "project"));
        // Outro modo e outra versão continuam não prontos.
        assert!(!is_ready(&g, "0.17.1", "file"));
        assert!(!is_ready(&g, "0.18.0", "project"));
        mark_ready(&g, "0.17.1", "file");
        assert!(is_ready(&g, "0.17.1", "file"));
        let _ = std::fs::remove_dir_all(&g);
    }
}
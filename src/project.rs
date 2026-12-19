// anvil-zig: modulo-verificado
//! Detecção de projeto Zig: a pasta que contém o `build.zig`.
//!
//! `build`, `test` e `zig_run` aceitam a pasta do projeto, o próprio
//! `build.zig` ou um `.zig` dentro de um projeto (sobe as pastas a partir
//! do arquivo até achar o `build.zig`). Fora de projeto, o arquivo é
//! compilado solto, como sempre.

use std::path::{Path, PathBuf};

/// Acha a pasta do projeto a partir de um caminho já canonicalizado:
/// - pasta: é projeto se contém `build.zig` diretamente;
/// - arquivo `build.zig`: o projeto é a pasta que o contém;
/// - outro arquivo: sobe as pastas a partir da pasta do arquivo.
///
/// `None` quando não há projeto (arquivo solto).
pub fn find_project(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        return if path.join("build.zig").is_file() {
            Some(path.to_path_buf())
        } else {
            None
        };
    }
    if path.file_name().is_some_and(|n| n == "build.zig") {
        return path.parent().map(Path::to_path_buf);
    }
    let mut dir = path.parent()?;
    loop {
        if dir.join("build.zig").is_file() {
            return Some(dir.to_path_buf());
        }
        dir = dir.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-project-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("proj/src")).unwrap();
        std::fs::write(root.join("proj/build.zig"), "pub fn build(b: *std.Build) void {}\n")
            .unwrap();
        std::fs::write(root.join("proj/src/main.zig"), "pub fn main() void {}\n").unwrap();
        std::fs::write(root.join("solto.zig"), "pub fn main() void {}\n").unwrap();
        root
    }

    #[test]
    fn pasta_com_build_zig_e_projeto() {
        let root = tmp_tree("dir");
        let proj = root.join("proj");
        assert_eq!(find_project(&proj), Some(proj.clone()));
        // Pasta sem build.zig não é projeto.
        assert_eq!(find_project(&proj.join("src")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_zig_aponta_para_a_pasta_que_o_contem() {
        let root = tmp_tree("bz");
        let proj = root.join("proj");
        assert_eq!(find_project(&proj.join("build.zig")), Some(proj.clone()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arquivo_dentro_do_projeto_sobe_ate_o_build_zig() {
        let root = tmp_tree("up");
        let proj = root.join("proj");
        assert_eq!(find_project(&proj.join("src/main.zig")), Some(proj.clone()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arquivo_fora_de_projeto_devolve_none() {
        let root = tmp_tree("solo");
        assert_eq!(find_project(&root.join("solto.zig")), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
//! Apoio comum aos testes de integração.

use std::path::{Path, PathBuf};

/// Toolchain usada nos testes: `$ANVIL_ZIG_HOME` ou `toolchain/` do repositório.
pub fn toolchain_home() -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    match std::env::var_os("ANVIL_ZIG_HOME").filter(|h| !h.is_empty()) {
        Some(home) => repo.join(home),
        None => repo.join("toolchain"),
    }
}

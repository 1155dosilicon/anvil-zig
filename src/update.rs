// anvil-zig: modulo-verificado
//! `anvil-zig update [--apply]`: consulta o índice oficial de lançamentos
//! do Zig e compara com a versão instalada. Com `--apply`, baixa o tarball
//! da estável mais nova, confere o sha256, instala ao lado da toolchain
//! atual (sem substituí-la) e revalida as fichas de migração contra o Zig
//! novo, listando as que venceram.
//!
//! Sem dependências novas (R1): o HTTP é feito pelo `curl` do sistema e o
//! sha256 é implementado aqui. A extração usa o `tar` do sistema (xz).
//! `ANVIL_ZIG_INDEX_URL` substitui a URL do índice (usado nos testes, que
//! servem tudo por um servidor local e nunca tocam a toolchain real).

use std::path::Path;
use std::process::{Command, ExitCode};

use serde_json::{json, Value};

use crate::cards;
use crate::toolchain::Toolchain;

/// Índice oficial de lançamentos do Zig.
pub const INDEX_URL: &str = "https://ziglang.org/download/index.json";

/// URL do índice: `ANVIL_ZIG_INDEX_URL` tem precedência (testes locais).
pub fn index_url() -> String {
    std::env::var("ANVIL_ZIG_INDEX_URL").unwrap_or_else(|_| INDEX_URL.to_string())
}

/// Alvo no formato do index.json (ex.: `x86_64-linux`).
pub fn target_key() -> String {
    format!("{}-linux", std::env::consts::ARCH)
}

/// Baixa `url` para o stdout via curl.
fn curl_stdout(url: &str) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "120", url])
        .output()
        .map_err(|e| format!("falha ao executar curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "download falhou ({url}): {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// Busca e parseia o index.json.
pub fn fetch_index(url: &str) -> Result<Value, String> {
    let body = curl_stdout(url)?;
    serde_json::from_slice(&body).map_err(|e| format!("index.json inválido ({url}): {e}"))
}

/// Versão estável `X.Y.Z` (rejeita `master`, sufixos `-dev` etc.).
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.split('.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let c = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

/// Estável mais nova do índice: (versão, entrada com os alvos).
pub fn latest_stable(index: &Value) -> Option<(String, Value)> {
    index
        .as_object()?
        .iter()
        .filter_map(|(k, v)| parse_version(k).map(|ver| (ver, k.clone(), v.clone())))
        .max_by_key(|(ver, _, _)| *ver)
        .map(|(_, k, v)| (k, v))
}

/// Versão do Zig instalado (`zig version`).
pub fn current_version(tc: &Toolchain) -> Result<String, String> {
    let out = Command::new(&tc.zig)
        .arg("version")
        .output()
        .map_err(|e| format!("falha ao executar {}: {e}", tc.zig.display()))?;
    if !out.status.success() {
        return Err(format!(
            "zig version falhou: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// SHA-256 (implementação local, sem dependências) em hexadecimal minúsculo.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// Baixa um arquivo para `dest` via curl.
fn download(url: &str, dest: &Path) -> Result<(), String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "600", "-o"])
        .arg(dest)
        .arg(url)
        .output()
        .map_err(|e| format!("falha ao executar curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "download falhou ({url}): {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Cópia recursiva (fallback quando rename cruza dispositivos).
fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = dst.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Fichas que não se sustentam no Zig novo: o "antes" volta a compilar ou
/// o "agora" deixou de compilar. Devolve (ids vencidos, erros de execução).
pub fn expired_cards(tc: &Toolchain, global_cache: &Path) -> (Vec<String>, Vec<String>) {
    let mut expired = Vec::new();
    let mut errors = Vec::new();
    for card in cards::CARDS {
        match cards::check_card(tc, card, global_cache) {
            Ok(check) => {
                if !check.problems().is_empty() {
                    expired.push(card.id.to_string());
                }
            }
            Err(e) => errors.push(format!("{}: {e}", card.id)),
        }
    }
    (expired, errors)
}

/// Baixa, confere o sha256 e instala `zig-<version>` ao lado da toolchain
/// atual; depois revalida as fichas contra o Zig novo.
pub fn apply(tc: &Toolchain, version: &str, entry: &Value) -> Result<Value, String> {
    let key = target_key();
    let target = entry
        .get(&key)
        .ok_or_else(|| format!("índice sem o alvo {key} para a versão {version}"))?;
    let tarball = target
        .get("tarball")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("entrada sem 'tarball' para {version}/{key}"))?;
    let expected = target
        .get("shasum")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("entrada sem 'shasum' para {version}/{key}"))?;

    let dest = tc.root.join(format!("zig-{version}"));
    if dest.exists() {
        return Err(format!("{} já existe; nada a fazer", dest.display()));
    }

    let work = std::env::temp_dir().join(format!("anvil-update-{}-{version}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = apply_inner(tc, tarball, expected, &work, &dest);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn apply_inner(
    tc: &Toolchain,
    tarball: &str,
    expected: &str,
    work: &Path,
    dest: &Path,
) -> Result<Value, String> {
    let tar_path = work.join("zig.tar.xz");
    download(tarball, &tar_path)?;
    let data = std::fs::read(&tar_path).map_err(|e| e.to_string())?;
    let sha = sha256_hex(&data);
    if sha != expected.to_lowercase() {
        return Err(format!(
            "sha256 não confere: esperado {expected}, obtido {sha}; nada foi instalado"
        ));
    }
    let out = Command::new("tar")
        .arg("-xJf")
        .arg(&tar_path)
        .arg("-C")
        .arg(work)
        .output()
        .map_err(|e| format!("falha ao executar tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "extração falhou: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // O diretório extraído tem nome variável (zig-linux-x86_64-X.Y.Z,
    // zig-X.Y.Z...): procura o que contém o binário `zig`.
    let extracted = std::fs::read_dir(work)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.join("zig").is_file())
        .ok_or_else(|| "tarball sem diretório contendo o binário zig".to_string())?;
    std::fs::create_dir_all(&tc.root).map_err(|e| e.to_string())?;
    if std::fs::rename(&extracted, dest).is_err() {
        // Outro dispositivo (ex.: /tmp em memória): copia para uma pasta
        // provisória e só então renomeia, para uma cópia interrompida nunca
        // ser escolhida como a versão mais nova.
        let staging = tc.root.join(format!(".instalando-{}", std::process::id()));
        let copied = copy_dir_all(&extracted, &staging)
            .and_then(|()| std::fs::rename(&staging, dest).map_err(|e| e.to_string()));
        if let Err(e) = copied {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("instalação falhou: {e}"));
        }
    }

    let new_tc = Toolchain {
        root: tc.root.clone(),
        zig: dest.join("zig"),
        zls: tc.zls.clone(),
    };
    let gcache = work.join("gcache");
    let (expired, errors) = expired_cards(&new_tc, &gcache);
    Ok(json!({
        "applied": true,
        "installed": dest,
        "sha256": sha,
        "expired_cards": expired,
        "check_errors": errors,
    }))
}

/// Ponto de entrada do comando `update` no CLI.
pub fn run(do_apply: bool) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    let url = index_url();
    let index = match fetch_index(&url) {
        Ok(index) => index,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let (latest, entry) = match latest_stable(&index) {
        Some(v) => v,
        None => {
            eprintln!("nenhuma versão estável no índice ({url})");
            return ExitCode::from(1);
        }
    };
    let current = match current_version(&tc) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let newer = match (parse_version(&latest), parse_version(&current)) {
        (Some(l), Some(c)) => l > c,
        // Versão local não-estável (dev): compara pelo nome.
        _ => latest != current,
    };
    let mut out = json!({
        "current": current,
        "latest": latest,
        "update_available": newer,
        "target": target_key(),
    });
    if do_apply {
        if !newer {
            out["applied"] = json!(false);
            out["reason"] = json!("já está na estável mais nova");
        } else {
            match apply(&tc, &latest, &entry) {
                Ok(extra) => {
                    for (k, v) in extra.as_object().unwrap() {
                        out[k] = v.clone();
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
            }
        }
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_so_aceita_estavel_x_y_z() {
        assert_eq!(parse_version("0.17.1"), Some((0, 17, 1)));
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("master"), None);
        assert_eq!(parse_version("0.17.0-dev.1"), None);
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("a.b.c"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn latest_stable_ignora_master_e_dev_e_pega_a_maior() {
        let index = json!({
            "master": {"version": "0.18.0-dev.1"},
            "0.17.1": {"x86_64-linux": {"tarball": "t1"}},
            "0.16.0": {"x86_64-linux": {"tarball": "t2"}},
            "0.17.0-dev.42": {},
            "0.9.0": {}
        });
        let (ver, entry) = latest_stable(&index).unwrap();
        assert_eq!(ver, "0.17.1");
        assert_eq!(entry["x86_64-linux"]["tarball"], "t1");
        assert!(latest_stable(&json!({"master": {}})).is_none());
        assert!(latest_stable(&json!([])).is_none());
    }

    #[test]
    fn sha256_confere_com_vetores_conhecidos() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Mais de um bloco (64 bytes) e padding no limite.
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn target_key_tem_formato_do_indice() {
        let key = target_key();
        assert!(key.ends_with("-linux"), "key: {key}");
        assert!(key.starts_with(std::env::consts::ARCH));
    }
}
// anvil-zig: modulo-verificado
//! Ferramenta `zig_notes` e comando `notes`: procura um termo nas notas de
//! versão oficiais do Zig (0.15.1, 0.16.0 e 0.17.0), embutidas no binário a
//! partir de `notes/*.txt` (texto puro convertido do HTML de ziglang.org).
//!
//! Cada arquivo é dividido em seções `## `; a busca não diferencia
//! maiúsculas, o índice é ignorado e seções cujo título contém o termo vêm
//! primeiro. Cada trecho traz a versão de origem e é limitado a
//! `langref::MAX_EXCERPT_CHARS` caracteres; o resultado a `MAX_EXCERPTS`
//! seções no total, na ordem 0.15.1 -> 0.16.0 -> 0.17.0.

use std::process::ExitCode;

use crate::langref::{window_around, MAX_EXCERPTS};

/// Notas de versão oficiais, em texto puro, por versão.
const NOTES: &[(&str, &str)] = &[
    ("0.15.1", include_str!("../notes/0.15.1.txt")),
    ("0.16.0", include_str!("../notes/0.16.0.txt")),
    ("0.17.0", include_str!("../notes/0.17.0.txt")),
];

/// Uma seção de nota de versão que contém o termo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    /// Versão do Zig a que a nota pertence (ex.: "0.16.0").
    pub version: String,
    /// Título da seção (ex.: "Writergate").
    pub section: String,
    /// Texto puro da seção (possivelmente uma janela ao redor do termo).
    pub text: String,
}

/// Resultado da busca: trechos e sinal de corte (seções ou texto).
#[derive(Debug)]
pub struct NotesOutcome {
    pub excerpts: Vec<Excerpt>,
    pub truncated: bool,
}

/// Divide uma nota em seções `## `, ignorando o índice (que cita todos os
/// títulos e poluiria a busca). Devolve (título, corpo) por seção.
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            if let Some((title, body)) = current.take() {
                if title != "Table of Contents" {
                    out.push((title, body));
                }
            }
            let title = title.trim_end().trim_end_matches('§').trim().to_string();
            current = Some((title, String::new()));
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some((title, body)) = current {
        if title != "Table of Contents" {
            out.push((title, body));
        }
    }
    out
}

/// Busca o termo (sem diferenciar maiúsculas) nas três notas. Função pura
/// sobre os textos embutidos, testável sem disco nem toolchain.
pub fn find_term(term: &str) -> NotesOutcome {
    let term_lower = term.to_lowercase();
    let mut excerpts = Vec::new();
    let mut truncated = false;
    let mut excess = false;
    'versions: for (version, text) in NOTES {
        let secs = sections(text);
        let mut used = vec![false; secs.len()];
        for title_pass in [true, false] {
            for (i, (title, body)) in secs.iter().enumerate() {
                if used[i] {
                    continue;
                }
                let hay = if title_pass { title.as_str() } else { body.as_str() };
                if !hay.to_lowercase().contains(&term_lower) {
                    continue;
                }
                if excerpts.len() >= MAX_EXCERPTS {
                    excess = true;
                    break 'versions;
                }
                used[i] = true;
                let body = body.trim();
                let (window, cut) = window_around(body, &term_lower);
                truncated |= cut;
                excerpts.push(Excerpt {
                    version: version.to_string(),
                    section: title.clone(),
                    text: window,
                });
            }
        }
    }
    NotesOutcome { excerpts, truncated: truncated || excess }
}

/// Monta o texto puro com os trechos, compartilhado pelo CLI e pelo MCP.
pub fn format_excerpts(term: &str, outcome: &NotesOutcome) -> String {
    if outcome.excerpts.is_empty() {
        return format!("Nenhum trecho encontrado para \"{term}\".");
    }
    let mut out = String::new();
    for e in &outcome.excerpts {
        out.push_str(&format!("== Zig {}: {} ==\n\n{}\n\n", e.version, e.section, e.text));
    }
    if outcome.truncated {
        out.push_str("[resultado truncado]");
    } else {
        out.pop(); // remove a quebra final extra
    }
    out
}

/// Ponto de entrada do comando `notes` no CLI: imprime os trechos em texto
/// puro em stdout; nenhum trecho também é sucesso. As notas são embutidas,
/// então não precisa da toolchain.
pub fn run(term: &str) -> ExitCode {
    let outcome = find_term(term);
    println!("{}", format_excerpts(term, &outcome));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langref::MAX_EXCERPT_CHARS;

    const DOC: &str = concat!(
        "## 0.99.0 Release Notes\n\nintro\n\n",
        "## Table of Contents§\n\n- Alpha\n- Beta\n\n",
        "## Alpha§\n\nAlpha talks about widgets.\n\n",
        "## Beta§\n\nBeta is unrelated.\n",
    );

    #[test]
    fn sections_ignora_indice_e_tira_marcador() {
        let secs = sections(DOC);
        let titles: Vec<&str> = secs.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, vec!["0.99.0 Release Notes", "Alpha", "Beta"]);
        assert!(secs[1].1.contains("widgets"));
    }

    #[test]
    fn find_term_nas_notas_reais_traz_a_versao() {
        // Writergate é o tópico central das notas 0.15.1.
        let out = find_term("writergate");
        assert!(!out.excerpts.is_empty());
        assert!(out.excerpts.iter().any(|e| e.version == "0.15.1"));
        // fingerprint foi introduzido no build.zig.zon em 0.16.0.
        let out = find_term("fingerprint");
        assert!(out.excerpts.iter().any(|e| e.version == "0.16.0"));
        // O índice cita os títulos, mas não entra no resultado.
        let out = find_term("table of contents");
        assert!(out.excerpts.is_empty());
    }

    #[test]
    fn find_term_case_insensitive_e_sem_ocorrencia() {
        let out = find_term("WRITERGATE");
        assert!(!out.excerpts.is_empty());
        let out = find_term("nao-existe-anvil-notes");
        assert!(out.excerpts.is_empty());
        assert!(!out.truncated);
    }

    #[test]
    fn find_term_limita_secoes_e_marca_truncated() {
        // "the" aparece em muitas seções das três notas.
        let out = find_term("the");
        assert_eq!(out.excerpts.len(), MAX_EXCERPTS);
        assert!(out.truncated);
        for e in &out.excerpts {
            assert!(e.text.chars().count() <= MAX_EXCERPT_CHARS + 16);
        }
    }

    #[test]
    fn format_excerpts_mostra_versao_e_titulo() {
        let out = find_term("writergate");
        let text = format_excerpts("writergate", &out);
        assert!(text.starts_with("== Zig 0.15.1:"), "texto: {}", &text[..80.min(text.len())]);
        let vazio = find_term("nada");
        assert_eq!(
            format_excerpts("nada", &vazio),
            "Nenhum trecho encontrado para \"nada\"."
        );
    }

    #[test]
    fn versoes_em_ordem_crescente() {
        let out = find_term("std");
        let versions: Vec<&str> = out.excerpts.iter().map(|e| e.version.as_str()).collect();
        let mut sorted = versions.clone();
        sorted.sort();
        assert_eq!(versions, sorted);
    }
}
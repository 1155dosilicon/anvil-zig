// anvil-zig: modulo-verificado
//! Ferramenta `zig_notes` e comando `notes`: procura um termo nas notas de
//! versão oficiais do Zig (0.17.0, 0.16.0 e 0.15.1), embutidas no binário a
//! partir de `notes/*.txt`.
//!
//! Usa a mesma função `langref::search_sections` da referência da linguagem;
//! como as notas entram da versão mais nova para a mais velha, dentro de cada
//! grupo (título igual -> termo no título -> corpo) a versão mais nova vem
//! primeiro.

use std::process::ExitCode;

use crate::langref::{format_outcome, search_sections, DocSearchOutcome, DocSection};

/// Notas de versão oficiais em texto puro, da versão mais nova para a mais velha.
const NOTES: &[(&str, &str)] = &[
    ("0.17.0", include_str!("../notes/0.17.0.txt")),
    ("0.16.0", include_str!("../notes/0.16.0.txt")),
    ("0.15.1", include_str!("../notes/0.15.1.txt")),
];

/// Divide uma nota em seções `## `, ignorando o índice (que cita todos os
/// títulos e poluiria a busca).
fn parse_sections(version: &str, text: &str) -> Vec<DocSection> {
    let mut out = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            if let Some((prev_title, body)) = current.take() {
                if prev_title != "Table of Contents" {
                    let header = format!("== Zig {version}: {prev_title} ==");
                    out.push(DocSection {
                        header,
                        title: prev_title,
                        body: body.trim().to_string(),
                    });
                }
            }
            let clean = title.trim_end().trim_end_matches('§').trim().to_string();
            current = Some((clean, String::new()));
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some((prev_title, body)) = current {
        if prev_title != "Table of Contents" {
            let header = format!("== Zig {version}: {prev_title} ==");
            out.push(DocSection {
                header,
                title: prev_title,
                body: body.trim().to_string(),
            });
        }
    }
    out
}

/// Busca o termo nas três notas usando o mesmo motor do `langref`.
/// Função pura sobre os textos embutidos, testável sem disco nem toolchain.
pub fn find_term(term: &str) -> DocSearchOutcome {
    let mut all = Vec::new();
    for (version, text) in NOTES {
        all.extend(parse_sections(version, text));
    }
    search_sections(&all, term)
}

/// Ponto de entrada do comando `notes` no CLI: imprime os trechos em texto
/// puro em stdout (mesma saída do MCP); nenhum trecho também é sucesso.
pub fn run(term: &str) -> ExitCode {
    if term.trim().is_empty() {
        eprintln!("O termo não pode ser vazio.");
        return ExitCode::from(2);
    }
    let outcome = find_term(term);
    println!("{}", format_outcome(term, &outcome));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langref::MAX_RESPONSE_CHARS;

    const DOC: &str = concat!(
        "## 0.99.0 Release Notes\n\nintro\n\n",
        "## Table of Contents§\n\n- Alpha\n- Beta\n\n",
        "## Alpha§\n\nAlpha talks about widgets.\n\n",
        "## Beta§\n\nBeta is unrelated.\n",
    );

    #[test]
    fn parse_sections_ignora_indice_e_tira_marcador() {
        let secs = parse_sections("0.99.0", DOC);
        let titles: Vec<&str> = secs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, vec!["0.99.0 Release Notes", "Alpha", "Beta"]);
        assert_eq!(secs[1].header, "== Zig 0.99.0: Alpha ==");
        assert!(secs[1].body.contains("widgets"));
    }

    #[test]
    fn find_term_nas_notas_reais_traz_versao_e_respeita_teto() {
        // Writergate tem título exato em 0.15.1 -> vem primeiro.
        let out = find_term("writergate");
        let text = format_outcome("writergate", &out);
        assert!(!out.shown.is_empty());
        assert!(text.starts_with("== Zig 0.15.1: Writergate =="), "{text}");
        assert!(text.chars().count() <= MAX_RESPONSE_CHARS);

        // fingerprint aparece em 0.16.0 antes de 0.15.1 (versão mais nova primeiro).
        let out = find_term("fingerprint");
        let text = format_outcome("fingerprint", &out);
        assert!(text.starts_with("== Zig 0.16.0:"), "{text}");
        assert!(text.chars().count() <= MAX_RESPONSE_CHARS);

        // O índice não entra no resultado.
        let out = find_term("table of contents");
        assert!(out.shown.is_empty());
    }

    #[test]
    fn notes_io_comeca_pela_versao_nova_e_nao_traz_version() {
        let out = find_term("Io");
        let text = format_outcome("Io", &out);
        assert!(!out.shown.is_empty());
        assert!(
            text.starts_with("== Zig 0.17.0:") || text.starts_with("== Zig 0.16.0:"),
            "início inesperado: {}",
            text.lines().next().unwrap_or("")
        );
        assert!(!text.contains("OS Version Requirements"), "{text}");
        assert!(!text.contains("Version"), "trouxe Version indevidamente:\n{text}");
        assert!(
            text.chars().count() <= MAX_RESPONSE_CHARS,
            "passou de 9000: {}",
            text.chars().count()
        );
    }

    #[test]
    fn find_term_case_insensitive_e_sem_ocorrencia() {
        let out = find_term("WRITERGATE");
        assert!(!out.shown.is_empty());
        let out = find_term("nao-existe-anvil-notes");
        assert!(out.shown.is_empty());
        assert_eq!(
            format_outcome("nao-existe-anvil-notes", &out),
            "Nenhum trecho encontrado para \"nao-existe-anvil-notes\"."
        );
    }

    #[test]
    fn termo_comum_respeita_teto_de_9000_e_traz_outras_secoes() {
        let out = find_term("the");
        let text = format_outcome("the", &out);
        assert!(text.chars().count() <= MAX_RESPONSE_CHARS);
        assert!(!out.other_titles.is_empty());
        let last = text.lines().last().unwrap();
        assert!(last.starts_with("Outras seções"), "última linha: {last}");
    }

    #[test]
    fn dentro_do_mesmo_grupo_versao_mais_nova_vem_primeiro() {
        let out = find_term("std");
        // Todas as seções de título que contêm "std" devem estar em ordem decrescente de versão.
        let title_versions: Vec<&str> = out
            .shown
            .iter()
            .filter(|s| s.title.to_lowercase().contains("std"))
            .filter_map(|s| s.header.strip_prefix("== Zig ").and_then(|r| r.split(':').next()))
            .collect();
        assert!(!title_versions.is_empty());
        let mut expected = title_versions.clone();
        expected.sort_by(|a, b| b.cmp(a));
        assert_eq!(title_versions, expected);
    }
}

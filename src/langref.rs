// anvil-zig: modulo-verificado
//! Ferramenta `zig_langref` e comando `langref`: procura um termo na
//! referência da linguagem (`<zig>/doc/langref.html`) e devolve os trechos
//! das seções correspondentes em texto puro (sem HTML).
//!
//! O documento é dividido em seções `<h2 id="...">`; a busca é textual,
//! sem diferenciar maiúsculas, sobre o título e o corpo de cada seção
//! (a navegação e o índice são ignorados). Cada trecho é limitado a
//! `MAX_EXCERPT_CHARS` caracteres, numa janela ao redor da primeira
//! ocorrência, e o resultado a `MAX_EXCERPTS` seções.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::toolchain::Toolchain;

/// Teto de seções devolvidas por busca.
pub const MAX_EXCERPTS: usize = 8;
/// Teto de caracteres do texto de cada seção.
pub const MAX_EXCERPT_CHARS: usize = 4000;
/// Contexto (em caracteres) antes da primeira ocorrência na janela.
const CONTEXT_BEFORE: usize = 200;

/// Uma seção da referência que contém o termo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    /// Título da seção (ex.: "comptime").
    pub section: String,
    /// Id/âncora da seção no HTML (ex.: "comptime").
    pub id: String,
    /// Texto puro da seção (possivelmente uma janela ao redor do termo).
    pub text: String,
}

/// Resultado da busca: trechos e sinal de corte (seções ou texto).
#[derive(Debug)]
pub struct LangrefOutcome {
    pub excerpts: Vec<Excerpt>,
    pub truncated: bool,
}

/// Erros que impedem a busca.
#[derive(Debug)]
pub enum LangrefError {
    /// O arquivo langref.html não existe na toolchain.
    DocNotFound(String),
    /// Falha de I/O ao ler o documento.
    Io(String),
}

/// Caminho do langref.html, relativo ao binário do Zig.
pub fn langref_path(tc: &Toolchain) -> PathBuf {
    tc.zig
        .parent()
        .unwrap_or(Path::new("."))
        .join("doc")
        .join("langref.html")
}

/// Decodifica entidades HTML (&amp;, &lt;, &gt;, &quot;, &apos;, &nbsp;
/// e numéricas &#NN; / &#xHH;). Passe único: não decodifica em cascata.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let decoded = rest.find(';').filter(|&end| end <= 10).and_then(|end| {
            let ent = &rest[1..end];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => ent.strip_prefix('#').and_then(|n| {
                    let cp = match n.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => n.parse::<u32>().ok(),
                    };
                    cp.and_then(char::from_u32)
                }),
            };
            c.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Remove um bloco `<tag ...> ... </tag>` (script/style), repetidamente.
fn remove_blocks(html: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        match rest[start..].find(&close) {
            Some(end) => rest = &rest[start + end + close.len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Converte um fragmento HTML em texto puro: remove script/style e tags,
/// troca fronteiras de bloco por quebras de linha, decodifica entidades,
/// descarta os marcadores de âncora "§" e normaliza linhas em branco.
fn strip_html(html: &str) -> String {
    let s = remove_blocks(&remove_blocks(html, "script"), "style");
    let mut s = s;
    for (tag, sep) in [
        ("</p>", "\n\n"),
        ("</h2>", "\n"),
        ("</h3>", "\n"),
        ("</h4>", "\n"),
        ("</li>", "\n"),
        ("</tr>", "\n"),
        ("</td>", " "),
        ("</th>", " "),
        ("<pre>", "\n"),
        ("</pre>", "\n"),
        ("<br>", "\n"),
        ("<br/>", "\n"),
    ] {
        s = s.replace(tag, sep);
    }
    // Remove as tags restantes.
    let mut text = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = decode_entities(&text).replace(" §", "");
    // Normaliza: sem espaços no fim das linhas, no máx. uma linha em branco.
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

/// Divide o documento em seções `<h2 id="...">`, ignorando o cabeçalho de
/// versão e o índice (que citam todos os termos e poluiriam a busca).
fn sections(html: &str) -> Vec<(String, String, String)> {
    // Só o conteúdo principal: descarta rodapé e scripts após </main>.
    let body = html.split("</main>").next().unwrap_or(html);
    let mut out = Vec::new();
    let mut parts = body.split("<h2 ");
    parts.next(); // preâmbulo (head, navegação, título)
    for part in parts {
        let id = part
            .strip_prefix("id=\"")
            .and_then(|p| p.find('"').map(|end| &p[..end]))
            .unwrap_or("");
        if id.is_empty() || id == "zig-version" || id == "table-of-contents" {
            continue;
        }
        // O split consome "<h2 "; pula o resto da tag de abertura (atributos).
        let part = part.find('>').map(|p| &part[p + 1..]).unwrap_or(part);
        let (heading, rest) = match part.find("</h2>") {
            Some(end) => (&part[..end], &part[end + 5..]),
            None => (part, ""),
        };
        let title = strip_html(heading);
        let text = strip_html(rest);
        out.push((id.to_string(), title, text));
    }
    out
}

/// Janela de até `MAX_EXCERPT_CHARS` caracteres ao redor da primeira
/// ocorrência do termo (termo já em minúsculas). Devolve (janela, cortou).
/// Também usada pelo módulo `notes` nas notas de versão.
pub(crate) fn window_around(text: &str, term_lower: &str) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_EXCERPT_CHARS {
        return (text.to_string(), false);
    }
    let lower = text.to_lowercase();
    let match_char = lower
        .find(term_lower)
        .map(|pos| lower[..pos].chars().count())
        .unwrap_or(0);
    let mut start = match_char.saturating_sub(CONTEXT_BEFORE);
    // Recua até o início da linha para não cortar uma frase ao meio.
    while start > 0 && chars[start - 1] != '\n' {
        start -= 1;
    }
    let end = (start + MAX_EXCERPT_CHARS).min(chars.len());
    let mut window = String::new();
    if start > 0 {
        window.push_str("[…]\n");
    }
    window.extend(chars[start..end].iter());
    if end < chars.len() {
        window.push_str("\n[…]");
    }
    (window, true)
}

/// Busca o termo (sem diferenciar maiúsculas) nas seções do documento.
/// Seções cujo título contém o termo vêm primeiro; depois, as que o
/// contêm apenas no corpo, em ordem de documento. Função pura sobre o
/// HTML, testável sem disco.
pub fn find_term(html: &str, term: &str) -> LangrefOutcome {
    let term_lower = term.to_lowercase();
    let secs = sections(html);
    let mut used = vec![false; secs.len()];
    let mut excerpts = Vec::new();
    let mut truncated = false;
    let mut excess = false;
    'passes: for title_pass in [true, false] {
        for (i, (id, title, text)) in secs.iter().enumerate() {
            if used[i] {
                continue;
            }
            let hay = if title_pass { title } else { text };
            if !hay.to_lowercase().contains(&term_lower) {
                continue;
            }
            if excerpts.len() >= MAX_EXCERPTS {
                excess = true;
                break 'passes;
            }
            used[i] = true;
            let (window, cut) = window_around(text, &term_lower);
            truncated |= cut;
            excerpts.push(Excerpt { section: title.clone(), id: id.clone(), text: window });
        }
    }
    LangrefOutcome { excerpts, truncated: truncated || excess }
}

/// Lê o langref.html da toolchain e busca o termo.
pub fn search(tc: &Toolchain, term: &str) -> Result<LangrefOutcome, LangrefError> {
    let path = langref_path(tc);
    if !path.is_file() {
        return Err(LangrefError::DocNotFound(path.display().to_string()));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| LangrefError::Io(format!("Falha ao ler {}: {e}", path.display())))?;
    let html = String::from_utf8_lossy(&bytes);
    Ok(find_term(&html, term))
}

/// Monta o texto puro com os trechos, compartilhado pelo CLI e pelo MCP.
pub fn format_excerpts(term: &str, outcome: &LangrefOutcome) -> String {
    if outcome.excerpts.is_empty() {
        return format!("Nenhum trecho encontrado para \"{term}\".");
    }
    let mut out = String::new();
    for e in &outcome.excerpts {
        out.push_str(&format!("== {} (#{}) ==\n\n{}\n\n", e.section, e.id, e.text));
    }
    if outcome.truncated {
        out.push_str("[resultado truncado]");
    } else {
        out.pop(); // remove a quebra final extra
    }
    out
}

/// Ponto de entrada do comando `langref` no CLI: imprime os trechos em
/// texto puro em stdout; nenhum trecho também é sucesso.
pub fn run(term: &str) -> ExitCode {
    let tc = match Toolchain::require() {
        Ok(tc) => tc,
        Err(code) => return code,
    };
    let outcome = match search(&tc, term) {
        Ok(outcome) => outcome,
        Err(LangrefError::DocNotFound(path)) => {
            eprintln!("Referência da linguagem não encontrada em {path}.");
            return ExitCode::FAILURE;
        }
        Err(LangrefError::Io(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    println!("{}", format_excerpts(term, &outcome));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = concat!(
        "<html><head><style>p{color:red}</style></head><body>\n",
        "<h2 id=\"zig-version\">Zig Version</h2><p>0.17.1</p>\n",
        "<h2 id=\"table-of-contents\">Table of Contents</h2><ul><li>Alpha</li><li>Beta</li></ul>\n",
        "<main>\n",
        "<h2 id=\"Alpha\"><a href=\"#toc-Alpha\">Alpha</a> <a class=\"hdr\" href=\"#Alpha\">§</a></h2>\n",
        "<p>Alpha talks about widgets &amp; gadgets.</p>\n",
        "<pre><code>if (a &gt; b) a else b;</code></pre>\n",
        "<h2 id=\"Beta\"><a href=\"#toc-Beta\">Beta</a> <a class=\"hdr\" href=\"#Beta\">§</a></h2>\n",
        "<p>Beta is unrelated.</p>\n",
        "<script>var x = 1;</script>\n",
        "</main></body></html>\n",
    );

    #[test]
    fn decode_entities_nomeadas_numericas_e_sem_cascata() {
        assert_eq!(decode_entities("a &lt; b &amp;&amp; c &gt; d"), "a < b && c > d");
        assert_eq!(decode_entities("&quot;x&quot; &apos;y&apos; a&nbsp;b"), "\"x\" 'y' a b");
        assert_eq!(decode_entities("&#65;&#x42;"), "AB");
        // &amp;lt; deve virar "&lt;" literal, não "<".
        assert_eq!(decode_entities("&amp;lt;"), "&lt;");
        assert_eq!(decode_entities("sem entidades & solto"), "sem entidades & solto");
    }

    #[test]
    fn strip_html_remove_tags_script_style_e_preserva_codigo() {
        let html = concat!(
            "<style>p{}</style><p>um &amp; dois</p>\n",
            "<pre><code><span class=\"tok-kw\">if</span> (a &gt; b) {\n    x();\n}</code></pre>\n",
            "<script>evil();</script>",
        );
        let text = strip_html(html);
        assert!(text.contains("um & dois"), "texto: {text}");
        assert!(text.contains("if (a > b) {\n    x();\n}"), "texto: {text}");
        assert!(!text.contains("evil"));
        assert!(!text.contains("tok-kw"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn sections_ignora_versao_e_indice() {
        let secs = sections(DOC);
        let ids: Vec<&str> = secs.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["Alpha", "Beta"]);
        assert_eq!(secs[0].1, "Alpha");
        assert!(secs[0].2.contains("widgets & gadgets"));
        assert!(secs[0].2.contains("if (a > b) a else b;"));
    }

    #[test]
    fn find_term_case_insensitive_no_corpo_e_no_titulo() {
        let out = find_term(DOC, "WIDGETS");
        assert_eq!(out.excerpts.len(), 1);
        assert_eq!(out.excerpts[0].id, "Alpha");
        assert_eq!(out.excerpts[0].section, "Alpha");
        assert!(out.excerpts[0].text.contains("widgets & gadgets"));
        assert!(!out.truncated);
        // Termo que só existe no título.
        let out = find_term(DOC, "beta");
        assert_eq!(out.excerpts.len(), 1);
        assert_eq!(out.excerpts[0].id, "Beta");
        // O índice cita Alpha e Beta, mas não entra no resultado.
        let out = find_term(DOC, "table of contents");
        assert!(out.excerpts.is_empty());
    }

    #[test]
    fn find_term_prioriza_titulo_sobre_corpo() {
        let html = concat!(
            "<main>",
            "<h2 id=\"A\">Alpha</h2><p>fala de widget no corpo</p>",
            "<h2 id=\"widget\">widget</h2><p>seção canônica do widget</p>",
            "</main>",
        );
        let out = find_term(html, "widget");
        assert_eq!(out.excerpts.len(), 2);
        assert_eq!(out.excerpts[0].id, "widget");
        assert_eq!(out.excerpts[1].id, "A");
    }

    #[test]
    fn find_term_sem_ocorrencia_devolve_vazio() {
        let out = find_term(DOC, "nao-existe-anvil");
        assert!(out.excerpts.is_empty());
        assert!(!out.truncated);
    }

    #[test]
    fn find_term_limita_secoes_e_marca_truncated() {
        let mut html = String::from("<main>");
        for i in 0..MAX_EXCERPTS + 3 {
            html.push_str(&format!(
                "<h2 id=\"S{i}\">S{i}</h2><p>fala de widget aqui</p>\n"
            ));
        }
        html.push_str("</main>");
        let out = find_term(&html, "widget");
        assert_eq!(out.excerpts.len(), MAX_EXCERPTS);
        assert!(out.truncated);
    }

    #[test]
    fn janela_longo_corta_ao_redor_da_ocorrencia() {
        let mut text = String::new();
        for _ in 0..400 {
            text.push_str("linha de enchimento sem o termo\n");
        }
        text.push_str("aqui esta o widget perdido\n");
        for _ in 0..400 {
            text.push_str("mais enchimento depois do termo\n");
        }
        let (window, cut) = window_around(&text, "widget");
        assert!(cut);
        assert!(window.chars().count() <= MAX_EXCERPT_CHARS + 16);
        assert!(window.contains("aqui esta o widget perdido"));
        assert!(window.starts_with("[…]"));
        assert!(window.ends_with("[…]"));
    }

    #[test]
    fn format_excerpts_texto_puro_com_titulo_e_ancora() {
        let out = find_term(DOC, "widgets");
        let text = format_excerpts("widgets", &out);
        assert!(text.starts_with("== Alpha (#Alpha) =="), "texto: {text}");
        assert!(text.contains("widgets & gadgets"));
        assert!(!text.contains('<'));
        let vazio = find_term(DOC, "nada");
        assert_eq!(
            format_excerpts("nada", &vazio),
            "Nenhum trecho encontrado para \"nada\"."
        );
    }

    #[test]
    fn langref_path_fica_ao_lado_do_binario() {
        let tc = Toolchain::resolve(Some(Path::new("/tc")), Path::new("/"));
        assert_eq!(langref_path(&tc), Path::new("/tc/zig-0.17.1/doc/langref.html"));
    }

    #[test]
    fn search_sem_doc_devolve_erro() {
        let tc = Toolchain::resolve(Some(Path::new("/nao-existe-anvil-langref")), Path::new("/"));
        match search(&tc, "comptime") {
            Err(LangrefError::DocNotFound(p)) => assert!(p.contains("langref.html")),
            other => panic!("esperava DocNotFound, veio: {other:?}"),
        }
    }
}
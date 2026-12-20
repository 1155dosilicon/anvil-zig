// anvil-zig: modulo-verificado
//! Ferramenta `zig_langref` e comando `langref`: procura um termo na
//! referência da linguagem (`<zig>/doc/langref.html`) e devolve os trechos
//! das seções correspondentes em texto puro (sem HTML).
//!
//! Também fornece o motor único de busca e formatação (`search_sections`)
//! compartilhado com `notes`: casamento por palavra inteira com recuo para
//! pedaço de palavra, ordenação (título igual -> termo no título -> corpo),
//! cortes em fim de linha, teto total de 9000 caracteres e linha final com
//! até 15 outras seções.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::toolchain::Toolchain;

/// Teto de caracteres para seção cujo título é igual ao termo.
pub const EXACT_TITLE_MAX_CHARS: usize = 6_000;
/// Teto de caracteres para seção cujo título contém o termo.
pub const TITLE_MATCH_MAX_CHARS: usize = 2_000;
/// Teto de caracteres para trecho de seção que só cita o termo no corpo.
pub const BODY_EXCERPT_MAX_CHARS: usize = 700;
/// Teto total de caracteres da resposta inteira.
pub const MAX_RESPONSE_CHARS: usize = 9_000;
/// Máximo de títulos listados na linha final de outras seções.
pub const MAX_OTHER_TITLES: usize = 15;
/// Contexto aproximado antes da primeira citação no trecho de corpo.
const SNIPPET_CONTEXT_BEFORE: usize = 200;

/// Seção genérica (da referência da linguagem ou das notas de versão).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocSection {
    /// Cabeçalho exibido na saída (ex.: `== @splat (#splat) ==`).
    pub header: String,
    /// Título limpo usado para casar e listar outras seções.
    pub title: String,
    /// Corpo em texto puro.
    pub body: String,
}

/// Seção incluída na resposta final, com o texto já recortado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownSection {
    pub header: String,
    pub title: String,
    pub text: String,
}

/// Resultado da busca compartilhada por `langref` e `notes`.
#[derive(Debug)]
pub struct DocSearchOutcome {
    pub shown: Vec<ShownSection>,
    pub other_titles: Vec<String>,
    pub total_other: usize,
}

/// Erros que impedem a busca na referência.
#[derive(Debug)]
pub enum LangrefError {
    /// O arquivo langref.html não existe na toolchain.
    DocNotFound(String),
    /// Falha de I/O ao ler o documento.
    Io(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchTier {
    ExactTitle,
    TitleContains,
    BodyOnly,
}

/// Caminho do langref.html, relativo ao binário do Zig.
pub fn langref_path(tc: &Toolchain) -> PathBuf {
    tc.zig
        .parent()
        .unwrap_or(Path::new("."))
        .join("doc")
        .join("langref.html")
}

/// Verdadeiro para letra, número ou `_` (define fronteira de palavra).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Procura `needle` (já em minúsculas) em `hay` (já em minúsculas).
/// Quando `whole_word` é true, exige que os vizinhos não sejam letra,
/// número nem `_` (termos com `@` ou `.` funcionam do mesmo jeito).
pub(crate) fn find_occurrence(hay: &str, needle: &str, whole_word: bool) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    if !whole_word {
        return hay.find(needle);
    }
    let mut from = 0;
    while let Some(rel) = hay[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        let left_ok = hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let right_ok = hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_word_char(c));
        if left_ok && right_ok {
            return Some(start);
        }
        let step = hay[start..].chars().next().map_or(1, char::len_utf8);
        from = start + step;
    }
    None
}

/// Corta `text` do início até no máximo `max_chars` caracteres, sempre em
/// fim de linha (ou no teto de caracteres se a primeira linha for maior).
fn truncate_lines(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let marker = "\n[…]";
    let budget = max_chars.saturating_sub(marker.chars().count());
    let mut out = String::new();
    let mut used = 0usize;
    for line in text.lines() {
        let line_len = line.chars().count();
        let sep = usize::from(!out.is_empty());
        if used + sep + line_len > budget {
            break;
        }
        if sep > 0 {
            out.push('\n');
        }
        out.push_str(line);
        used += sep + line_len;
    }
    if out.is_empty() {
        out = text.chars().take(budget).collect();
    }
    out.push_str(marker);
    out
}

/// Recorta uma única linha longa ao redor da posição `match_char`, cabendo
/// em `max_chars` caracteres.
fn slice_single_line(line: &str, match_char: usize, max_chars: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        return line.to_string();
    }
    let budget = max_chars.saturating_sub(6);
    let mut start = match_char.saturating_sub(SNIPPET_CONTEXT_BEFORE.min(budget / 3));
    let mut end = (start + budget).min(chars.len());
    if end - start < budget {
        start = end.saturating_sub(budget);
        end = (start + budget).min(chars.len());
    }
    let mut out = String::new();
    if start > 0 {
        out.push_str("[…]");
    }
    out.extend(chars[start..end].iter());
    if end < chars.len() {
        out.push_str("[…]");
    }
    out
}

/// Conta caracteres de `lines[first..=last]` unidos por `\n`.
fn lines_span_chars(line_lens: &[usize], first: usize, last: usize) -> usize {
    let text_chars: usize = line_lens[first..=last].iter().sum();
    text_chars + (last - first)
}

/// Trecho de até `max_chars` caracteres em volta da primeira citação do
/// termo, cortado em fim de linha.
pub(crate) fn snippet_around(
    text: &str,
    term_lower: &str,
    whole_word: bool,
    max_chars: usize,
) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut match_line = 0usize;
    let mut match_char_in_line = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_lowercase();
        if let Some(pos) = find_occurrence(&lower, term_lower, whole_word) {
            match_line = idx;
            match_char_in_line = lower[..pos].chars().count();
            break;
        }
    }
    let line_lens: Vec<usize> = lines.iter().map(|l| l.chars().count()).collect();
    let budget = max_chars.saturating_sub(8); // reserva "[…]\n" e "\n[…]"
    if line_lens[match_line] > budget {
        return slice_single_line(lines[match_line], match_char_in_line, max_chars);
    }

    let mut first = match_line;
    let mut last = match_line;
    while first > 0 {
        let cand_before = lines_span_chars(&line_lens, first - 1, match_line);
        let cand_total = lines_span_chars(&line_lens, first - 1, last);
        if cand_before <= SNIPPET_CONTEXT_BEFORE && cand_total <= budget {
            first -= 1;
        } else {
            break;
        }
    }
    while last + 1 < lines.len() {
        let cand_total = lines_span_chars(&line_lens, first, last + 1);
        if cand_total <= budget {
            last += 1;
        } else {
            break;
        }
    }
    while first > 0 {
        let cand_total = lines_span_chars(&line_lens, first - 1, last);
        if cand_total <= budget {
            first -= 1;
        } else {
            break;
        }
    }

    let mut out = String::new();
    if first > 0 {
        out.push_str("[…]\n");
    }
    for (i, line) in lines[first..=last].iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    if last + 1 < lines.len() {
        out.push_str("\n[…]");
    }
    out
}

/// Classifica as seções nos três grupos preservando a ordem original dentro
/// de cada grupo: título igual -> termo no título -> só no corpo.
fn rank_sections<'a>(
    sections: &'a [DocSection],
    term_lower: &str,
    whole_word: bool,
) -> Vec<(&'a DocSection, MatchTier)> {
    let mut exact = Vec::new();
    let mut in_title = Vec::new();
    let mut in_body = Vec::new();
    for sec in sections {
        let title_lower = sec.title.trim().to_lowercase();
        if title_lower == term_lower {
            exact.push((sec, MatchTier::ExactTitle));
        } else if find_occurrence(&title_lower, term_lower, whole_word).is_some() {
            in_title.push((sec, MatchTier::TitleContains));
        } else if find_occurrence(&sec.body.to_lowercase(), term_lower, whole_word).is_some() {
            in_body.push((sec, MatchTier::BodyOnly));
        }
    }
    exact.extend(in_title);
    exact.extend(in_body);
    exact
}

/// Formata a linha final de outras seções a partir dos títulos escolhidos.
fn format_other_line(titles: &[String], total: usize) -> String {
    if titles.is_empty() {
        return String::new();
    }
    let prefix = if total > MAX_OTHER_TITLES {
        format!("Outras seções ({MAX_OTHER_TITLES} de {total}): ")
    } else {
        "Outras seções: ".to_string()
    };
    format!("{prefix}{}", titles.join("; "))
}

/// Coleta títulos únicos das seções restantes (em ordem) e escolhe até
/// `MAX_OTHER_TITLES` títulos que cabem em `max_chars`.
fn pick_other_titles(
    rest: &[(&DocSection, MatchTier)],
    max_chars: usize,
) -> (Vec<String>, usize) {
    if rest.is_empty() || max_chars == 0 {
        return (Vec::new(), 0);
    }
    let mut unique: Vec<&str> = Vec::new();
    for (sec, _) in rest {
        let t = sec.title.trim();
        if !t.is_empty() && !unique.contains(&t) {
            unique.push(t);
        }
    }
    if unique.is_empty() {
        return (Vec::new(), 0);
    }
    let total = unique.len();
    let prefix_len = if total > MAX_OTHER_TITLES {
        format!("Outras seções ({MAX_OTHER_TITLES} de {total}): ")
            .chars()
            .count()
    } else {
        "Outras seções: ".chars().count()
    };
    let mut used = prefix_len;
    let mut listed = Vec::new();
    for title in unique.into_iter().take(MAX_OTHER_TITLES) {
        let sep = if listed.is_empty() { 0 } else { 2 };
        let needed = used + sep + title.chars().count();
        if needed > max_chars {
            break;
        }
        used = needed;
        listed.push(title.to_string());
    }
    (listed, total)
}

/// Monta o texto de uma seção já recortada.
fn render_shown_block(section: &ShownSection) -> String {
    if section.text.is_empty() {
        section.header.clone()
    } else {
        format!("{}\n\n{}", section.header, section.text)
    }
}

/// Formata o resultado de `search_sections` em texto puro (teto 9000 chars).
pub fn format_outcome(term: &str, outcome: &DocSearchOutcome) -> String {
    if outcome.shown.is_empty() {
        return format!("Nenhum trecho encontrado para \"{term}\".");
    }
    let mut out = String::new();
    for section in &outcome.shown {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&render_shown_block(section));
    }
    let footer = format_other_line(&outcome.other_titles, outcome.total_other);
    if !footer.is_empty() {
        out.push_str("\n\n");
        out.push_str(&footer);
    }
    out
}

/// Recorta uma seção conforme o grupo dela (título igual, título ou corpo).
fn excerpt_for_tier(
    sec: &DocSection,
    tier: MatchTier,
    term_lower: &str,
    whole_word: bool,
) -> String {
    let body = sec.body.trim();
    match tier {
        MatchTier::ExactTitle => truncate_lines(body, EXACT_TITLE_MAX_CHARS),
        MatchTier::TitleContains => truncate_lines(body, TITLE_MATCH_MAX_CHARS),
        MatchTier::BodyOnly => snippet_around(body, term_lower, whole_word, BODY_EXCERPT_MAX_CHARS),
    }
}

/// Função única de busca usada por `zig_langref` e `zig_notes`.
pub(crate) fn search_sections(sections: &[DocSection], term: &str) -> DocSearchOutcome {
    let term_lower = term.trim().to_lowercase();
    let mut whole_word = true;
    let mut ranked = rank_sections(sections, &term_lower, true);
    if ranked.is_empty() {
        whole_word = false;
        ranked = rank_sections(sections, &term_lower, false);
    }
    if ranked.is_empty() {
        return DocSearchOutcome {
            shown: Vec::new(),
            other_titles: Vec::new(),
            total_other: 0,
        };
    }

    let mut shown = Vec::new();
    let mut out_chars = 0usize;

    for idx in 0..ranked.len() {
        let (sec, tier) = ranked[idx];
        let excerpt = excerpt_for_tier(sec, tier, &term_lower, whole_word);
        let item = ShownSection {
            header: sec.header.clone(),
            title: sec.title.clone(),
            text: excerpt,
        };
        let block_chars = render_shown_block(&item).chars().count();
        let sep_len = if shown.is_empty() { 0 } else { 2 };
        let (next_titles, next_total) = pick_other_titles(&ranked[idx + 1..], MAX_RESPONSE_CHARS);
        let next_footer = format_other_line(&next_titles, next_total);
        let footer_cost = if next_footer.is_empty() {
            0
        } else {
            2 + next_footer.chars().count()
        };
        if out_chars + sep_len + block_chars + footer_cost <= MAX_RESPONSE_CHARS {
            out_chars += sep_len + block_chars;
            shown.push(item);
        } else {
            if shown.is_empty() {
                let header_overhead = item.header.chars().count() + 2;
                let avail = MAX_RESPONSE_CHARS
                    .saturating_sub(footer_cost)
                    .saturating_sub(header_overhead);
                let trimmed = ShownSection {
                    header: item.header,
                    title: item.title,
                    text: truncate_lines(&item.text, avail),
                };
                out_chars = render_shown_block(&trimmed).chars().count();
                shown.push(trimmed);
            }
            break;
        }
    }

    let rest = &ranked[shown.len()..];
    let room = MAX_RESPONSE_CHARS.saturating_sub(out_chars + 2);
    let (other_titles, total_other) = pick_other_titles(rest, room);

    DocSearchOutcome {
        shown,
        other_titles,
        total_other,
    }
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
    let mut s = remove_blocks(&remove_blocks(html, "script"), "style");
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

/// Localiza todas as aberturas `<h2 `, `<h3 ` e `<h4 ` no corpo HTML.
fn heading_positions(body: &str) -> Vec<(usize, char)> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'h'
            && matches!(bytes[i + 2], b'2' | b'3' | b'4')
            && bytes[i + 3] == b' '
        {
            out.push((i, bytes[i + 2] as char));
            i += 4;
        } else {
            i += 1;
        }
    }
    out
}

/// Divide o documento em seções `h2`, `h3` e `h4`, ignorando o cabeçalho de
/// versão e o índice (que citam todos os termos e poluiriam a busca).
fn sections(html: &str) -> Vec<DocSection> {
    let body = html.split("</main>").next().unwrap_or(html);
    let heads = heading_positions(body);
    let mut out = Vec::new();
    for (idx, &(start, level)) in heads.iter().enumerate() {
        let end = heads.get(idx + 1).map_or(body.len(), |&(p, _)| p);
        let part = &body[start + 4..end];
        let id = part
            .strip_prefix("id=\"")
            .and_then(|p| p.find('"').map(|e| &p[..e]))
            .unwrap_or("");
        if id.is_empty() || id == "zig-version" || id == "table-of-contents" {
            continue;
        }
        let after_open = part.find('>').map(|p| &part[p + 1..]).unwrap_or(part);
        let close_tag = format!("</h{level}>");
        let (heading, rest) = match after_open.find(&close_tag) {
            Some(e) => (&after_open[..e], &after_open[e + close_tag.len()..]),
            None => (after_open, ""),
        };
        let title = strip_html(heading);
        let text = strip_html(rest);
        let header = format!("== {title} (#{id}) ==");
        out.push(DocSection { header, title, body: text });
    }
    out
}

/// Busca o termo nas seções (h2, h3 e h4) do documento HTML. Função pura,
/// testável sem disco.
pub fn find_term(html: &str, term: &str) -> DocSearchOutcome {
    let secs = sections(html);
    search_sections(&secs, term)
}

/// Linha, assinatura e primeiro parágrafo de um builtin (`@memcpy`) na
/// referência; `None` se ele não tem seção própria.
pub fn builtin_doc(html: &str, name: &str) -> Option<(usize, String, Option<String>)> {
    let sec = sections(html).into_iter().find(|s| s.title == name)?;
    let anchor = sec.header.rsplit_once("(#")?.1.split(')').next()?.to_string();
    let pos = html.find(&format!("id=\"{anchor}\""))?;
    let flat = |p: &str| p.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut paragraphs = sec.body.split("\n\n").map(flat).filter(|p| !p.is_empty());
    let signature = paragraphs.next().filter(|s| s.starts_with(name))?;
    Some((html[..pos].matches('\n').count() + 1, signature, paragraphs.next()))
}

/// Lê o langref.html da toolchain e busca o termo.
pub fn search(tc: &Toolchain, term: &str) -> Result<DocSearchOutcome, LangrefError> {
    let path = langref_path(tc);
    if !path.is_file() {
        return Err(LangrefError::DocNotFound(path.display().to_string()));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| LangrefError::Io(format!("Falha ao ler {}: {e}", path.display())))?;
    let html = String::from_utf8_lossy(&bytes);
    Ok(find_term(&html, term))
}

/// Ponto de entrada do comando `langref` no CLI: imprime os trechos em
/// texto puro em stdout (mesma saída do MCP); nenhum trecho também é sucesso.
pub fn run(term: &str) -> ExitCode {
    if term.trim().is_empty() {
        eprintln!("O termo não pode ser vazio.");
        return ExitCode::from(2);
    }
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
    println!("{}", format_outcome(term, &outcome));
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
        "<h3 id=\"splat\"><a href=\"#toc-splat\">@splat</a> <a class=\"hdr\" href=\"#splat\">§</a></h3>\n",
        "<p>Produces an array or vector via @splat(x).</p>\n",
        "<h4 id=\"Deep\"><a href=\"#toc-Deep\">Deep Detail</a> <a class=\"hdr\" href=\"#Deep\">§</a></h4>\n",
        "<p>Deep mentions std.Io.Dir and @splat(0).</p>\n",
        "<h2 id=\"Beta\"><a href=\"#toc-Beta\">Beta</a> <a class=\"hdr\" href=\"#Beta\">§</a></h2>\n",
        "<p>Beta mentions version only.</p>\n",
        "<script>var x = 1;</script>\n",
        "</main></body></html>\n",
    );

    #[test]
    fn decode_entities_nomeadas_numericas_e_sem_cascata() {
        assert_eq!(decode_entities("a &lt; b &amp;&amp; c &gt; d"), "a < b && c > d");
        assert_eq!(decode_entities("&quot;x&quot; &apos;y&apos; a&nbsp;b"), "\"x\" 'y' a b");
        assert_eq!(decode_entities("&#65;&#x42;"), "AB");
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
    fn sections_divide_h2_h3_h4_e_ignora_versao_e_indice() {
        let secs = sections(DOC);
        let titles: Vec<&str> = secs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "@splat", "Deep Detail", "Beta"]);
        assert!(secs[0].body.contains("widgets & gadgets"));
        assert!(!secs[0].body.contains("@splat"));
        assert!(secs[1].body.contains("@splat(x)"));
        assert!(!secs[1].body.contains("Deep mentions"));
        assert!(secs[2].body.contains("std.Io.Dir"));
    }

    #[test]
    fn find_occurrence_palavra_inteira_com_arroba_ponto_e_recuo() {
        // "io" não casa dentro de "version", mas casa em "std.io.dir".
        assert!(find_occurrence("os version requirements", "io", true).is_none());
        assert!(find_occurrence("use std.io.dir", "io", true).is_some());
        assert!(find_occurrence("version e std.io.dir", "io", true).is_some());
        // Termo com @ e ponto.
        assert!(find_occurrence("the @splat(0) builtin", "@splat", true).is_some());
        assert!(find_occurrence("foo@splat(0)", "@splat", true).is_none());
        assert!(find_occurrence("use std.io.dir", "std.io", true).is_some());
        // Recuo para pedaço de palavra quando whole_word = false.
        assert!(find_occurrence("os version requirements", "io", false).is_some());
    }

    #[test]
    fn search_sections_ordena_exato_depois_titulo_depois_corpo_e_recua_so_se_preciso() {
        let secs = vec![
            DocSection {
                header: "== Body First ==".into(),
                title: "Body First".into(),
                body: "mentions foo here".into(),
            },
            DocSection {
                header: "== Foo Details ==".into(),
                title: "Foo Details".into(),
                body: "details about foo".into(),
            },
            DocSection {
                header: "== foo ==".into(),
                title: "foo".into(),
                body: "canonical foo".into(),
            },
            DocSection {
                header: "== Barfoo ==".into(),
                title: "Barfoo".into(),
                body: "contains barfoo only".into(),
            },
        ];
        let out = search_sections(&secs, "FOO");
        let text = format_outcome("FOO", &out);
        let titles: Vec<&str> = out.shown.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, vec!["foo", "Foo Details", "Body First"]);
        // Não traz "Barfoo" porque houve casamento por palavra inteira.
        assert!(!text.contains("Barfoo"), "{text}");

        // Sem palavra inteira, recua para pedaço de palavra.
        let sub = search_sections(&secs, "arfo");
        assert_eq!(sub.shown.len(), 1);
        assert_eq!(sub.shown[0].title, "Barfoo");
    }

    #[test]
    fn snippet_around_corta_em_fim_de_linha_ate_700_caracteres() {
        let mut text = String::new();
        for i in 0..80 {
            text.push_str(&format!("linha de enchimento numero {i:02} sem o termo\n"));
        }
        text.push_str("linha alvo com o widget exato\n");
        for i in 0..80 {
            text.push_str(&format!("linha posterior numero {i:02} sem o termo\n"));
        }
        let snip = snippet_around(&text, "widget", true, BODY_EXCERPT_MAX_CHARS);
        assert!(snip.chars().count() <= BODY_EXCERPT_MAX_CHARS, "len={}", snip.chars().count());
        assert!(snip.contains("linha alvo com o widget exato"), "{snip}");
        assert!(snip.starts_with("[…]\n"), "{snip}");
        assert!(snip.ends_with("\n[…]"), "{snip}");
        // Nenhuma linha de enchimento foi cortada ao meio.
        for line in snip.lines() {
            assert!(
                line == "[…]" || line.ends_with("sem o termo") || line.ends_with("exato"),
                "linha cortada ao meio: {line:?}"
            );
        }
    }

    #[test]
    fn search_sections_respeita_teto_de_9000_e_lista_ate_15_outras_secoes() {
        let mut secs = Vec::new();
        secs.push(DocSection {
            header: "== widget ==".into(),
            title: "widget".into(),
            body: "linha do widget principal\n".repeat(400), // > 6000 chars
        });
        for i in 0..30 {
            secs.push(DocSection {
                header: format!("== Secao {i:02} =="),
                title: format!("Secao {i:02}"),
                body: format!("texto introdutorio\n{}\nwidget citado aqui\n{}", "a".repeat(300), "b".repeat(500)),
            });
        }
        let out = search_sections(&secs, "widget");
        let text = format_outcome("widget", &out);
        assert!(
            text.chars().count() <= MAX_RESPONSE_CHARS,
            "passou de 9000: {}",
            text.chars().count()
        );
        assert_eq!(out.shown[0].title, "widget");
        assert!(out.shown[0].text.chars().count() <= EXACT_TITLE_MAX_CHARS);
        for s in &out.shown[1..] {
            assert!(s.text.chars().count() <= BODY_EXCERPT_MAX_CHARS);
        }
        assert!(!out.other_titles.is_empty());
        assert!(out.other_titles.len() <= MAX_OTHER_TITLES);
        let last_line = text.lines().last().unwrap();
        assert!(last_line.starts_with("Outras seções"), "última linha: {last_line}");
    }

    #[test]
    fn find_term_sem_ocorrencia_devolve_aviso() {
        let out = find_term(DOC, "nao-existe-anvil");
        assert!(out.shown.is_empty());
        assert_eq!(
            format_outcome("nao-existe-anvil", &out),
            "Nenhum trecho encontrado para \"nao-existe-anvil\"."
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

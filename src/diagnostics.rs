//! Extração de diagnósticos (arquivo, linha, coluna, mensagem, detalhe e notas)
//! da saída do Zig.
//!
//! Três formatos são tratados:
//! - erros de compilação (`arquivo:linha:coluna: error: mensagem`) e suas
//!   notas (`: note: `);
//! - falhas de teste em arquivo solto (`zig test`): linhas `N/M nome...` com
//!   saída, `FAIL (Erro)`, vazamento, log, pânico ou queda do processo;
//! - falhas de teste em projeto (`zig build test`): cabeçalhos
//!   `error: 'nome' failed:/leaked/logged/terminated/exited` com corpo indentado.

use std::collections::HashMap;

use serde::Serialize;

const DETAIL_MAX_CHARS: usize = 2000;
const TRUNC_SUFFIX: &str = "... [cortado]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}

/// Remove espaços das pontas e limita a `DETAIL_MAX_CHARS` caracteres em
/// fronteira UTF-8, terminando em `... [cortado]` quando há corte.
pub fn clean_detail(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= DETAIL_MAX_CHARS {
        return Some(trimmed.to_string());
    }
    let keep = DETAIL_MAX_CHARS - TRUNC_SUFFIX.chars().count();
    let cut = trimmed.char_indices().nth(keep).map(|(i, _)| i).unwrap_or(trimmed.len());
    Some(format!("{}{TRUNC_SUFFIX}", &trimmed[..cut]))
}

/// Divide `arquivo:linha:coluna` da direita para a esquerda (tolera `:` no caminho).
fn split_location(head: &str) -> Option<(String, u32, u32)> {
    let mut parts = head.rsplitn(3, ':');
    let column = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    let file = parts.next()?;
    if file.is_empty() {
        return None;
    }
    Some((file.to_string(), line, column))
}

/// Nota com o ponto da std que acusou o erro, quando o diagnóstico passa a
/// apontar para o código do usuário.
const RAISED_HERE: &str = "erro acusado aqui, dentro da biblioteca padrão";

/// Aponta `d` para `frame`, guardando o lugar original como nota.
fn move_to_user(d: &mut Diagnostic, (file, line, column): (String, u32, u32)) {
    let std_file = std::mem::replace(&mut d.file, file);
    d.notes.push(Note { file: std_file, line: d.line, column: d.column, message: RAISED_HERE.into() });
    (d.line, d.column) = (line, column);
}

/// Erros de compilação localizados (`: error: `) e as notas (`: note: `) que
/// os seguem. Notas sem erro anterior e erros sem localização são ignorados.
/// Um erro idêntico repetido (arquivo usado por dois executáveis do projeto)
/// aparece uma vez só. Erro dentro de `tc_root` (a std) passa para a linha do
/// usuário que levou a ele, achada em `referenced by:` ou nas notas.
pub fn parse_compile_errors(stderr: &str, tc_root: &str) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut accept_notes = false;
    let in_std = |file: &str| !tc_root.is_empty() && file.starts_with(tc_root);
    let mut in_trace = false;
    for line in stderr.lines() {
        if let Some((i, (file, l, c))) =
            line.find(": error: ").and_then(|i| split_location(&line[..i]).map(|loc| (i, loc)))
        {
            out.push(Diagnostic {
                file, line: l, column: c, message: line[i + 9..].to_string(),
                detail: None, notes: Vec::new(),
            });
            accept_notes = true;
            in_trace = false;
        } else if line == "referenced by:" {
            in_trace = true;
        } else if in_trace && line.starts_with(' ') {
            // `    main: src/main.zig:6:20`
            let frame = line.rsplit_once(": ").and_then(|(_, loc)| split_location(loc));
            if let (Some(last), Some(frame)) = (out.last_mut(), frame) {
                if in_std(&last.file) && !in_std(&frame.0) {
                    move_to_user(last, frame);
                }
            }
        } else if accept_notes {
            in_trace = false;
            if let Some((i, (file, l, c))) =
                line.find(": note: ").and_then(|i| split_location(&line[..i]).map(|loc| (i, loc)))
            {
                if let Some(last) = out.last_mut() {
                    last.notes.push(Note { file, line: l, column: c, message: line[i + 8..].to_string() });
                }
            } else if line.starts_with("error: ") {
                accept_notes = false;
            }
        }
    }
    let mut unique: Vec<Diagnostic> = Vec::with_capacity(out.len());
    // Posições em `unique` por lugar e mensagem: comparar cada erro com todos
    // os outros ficaria lento com milhares deles.
    let mut by_place: HashMap<(String, u32, u32, String), Vec<usize>> = HashMap::new();
    for mut d in out {
        if in_std(&d.file) {
            let user_note = d.notes.iter().find(|n| !in_std(&n.file));
            if let Some(frame) = user_note.map(|n| (n.file.clone(), n.line, n.column)) {
                move_to_user(&mut d, frame);
            }
        }
        // Vários pontos da std com o mesmo erro na mesma linha do usuário.
        let moved = d.notes.last().is_some_and(|n| n.message == RAISED_HERE);
        let same = by_place.entry((d.file.clone(), d.line, d.column, d.message.clone())).or_default();
        if !(moved && !same.is_empty() || same.iter().any(|&i| unique[i] == d)) {
            same.push(unique.len());
            unique.push(d);
        }
    }
    unique
}

/// Teto de diagnósticos em uma resposta: os primeiros bastam para corrigir, e
/// milhares deles encheriam o contexto de quem lê.
pub const MAX_DIAGNOSTICS: usize = 50;

/// Deixa no máximo [`MAX_DIAGNOSTICS`] e devolve quantos ficaram de fora. O Zig
/// lista os erros de um arquivo de baixo para cima: ao cortar, ordena por linha
/// dentro de cada arquivo, para sobrarem os do começo.
pub fn cap_diagnostics(diags: &mut Vec<Diagnostic>) -> usize {
    let omitted = diags.len().saturating_sub(MAX_DIAGNOSTICS);
    if omitted > 0 {
        let mut order: HashMap<String, usize> = HashMap::new();
        for d in diags.iter() {
            let next = order.len();
            order.entry(d.file.clone()).or_insert(next);
        }
        diags.sort_by_key(|d| (order[&d.file], d.line, d.column));
        diags.truncate(MAX_DIAGNOSTICS);
    }
    omitted
}

/// Teto de erros sem localização devolvidos de uma vez.
const MAX_UNLOCATED_ERRORS: usize = 20;

/// Linhas `error: ` que só repetem que algo falhou, sem dizer o motivo.
fn is_boilerplate_error(msg: &str) -> bool {
    msg.starts_with("the following ")
        || msg.starts_with("configure command ")
        || msg.ends_with(" compilation errors")
}

/// Falhas sem `arquivo:linha:coluna` na própria linha do erro: símbolo
/// indefinido no link, passo inexistente, comando do build que falhou e pânico
/// dentro do `build.zig` (apontado para o primeiro frame fora da toolchain).
/// Vazio quando a saída não traz nenhum motivo reconhecível.
pub fn parse_unlocated_errors(stderr: &str, fallback: &str, tc_root: &str) -> Vec<Diagnostic> {
    let at_fallback = |message: String, detail: Option<String>| Diagnostic {
        file: fallback.to_string(), line: 1, column: 1, message, detail, notes: Vec::new(),
    };
    // Depois do resumo só há a repetição da árvore de passos.
    let lines: Vec<&str> =
        stderr.lines().take_while(|l| !l.starts_with("Build Summary:")).collect();

    if let Some((idx, msg)) = lines.iter().enumerate().find_map(|(i, l)| {
        l.strip_prefix("panic: ").or_else(|| split_panic_line(l).map(|(_, m)| m)).map(|m| (i, m))
    }) {
        let mut diag = at_fallback(format!("pânico: {msg}"), clean_detail(&lines[..idx].join("\n")));
        let frame = lines[idx + 1..]
            .iter()
            .filter_map(|l| parse_frame(l))
            .find(|(f, _, _)| tc_root.is_empty() || !f.starts_with(tc_root));
        if let Some((file, line, column)) = frame {
            (diag.file, diag.line, diag.column) = (file, line, column);
        }
        return vec![diag];
    }

    // Cada erro distinto com as linhas indentadas que o seguem; o resto vai
    // para `context` (ex.: a saída do comando que falhou).
    let mut errors: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut context: Vec<&str> = Vec::new();
    let mut current: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(msg) = line.strip_prefix("error: ") {
            current = None;
            if !is_boilerplate_error(msg) {
                let pos = errors.iter().position(|(m, _)| *m == msg).unwrap_or_else(|| {
                    errors.push((msg, Vec::new()));
                    errors.len() - 1
                });
                current = Some(pos);
            }
        } else if let Some(cur) = current.filter(|_| line.starts_with(' ')) {
            errors[cur].1.push(line.trim());
        } else {
            current = None;
            let is_tree = |l: &str| l.trim_start().starts_with("+- ");
            if !is_tree(line) && !lines.get(i + 1).is_some_and(|n| is_tree(n)) {
                context.push(line);
            }
        }
    }
    let single = errors.len() == 1;
    errors
        .into_iter()
        .take(MAX_UNLOCATED_ERRORS)
        .map(|(msg, mut notes)| {
            if notes.is_empty() && single {
                notes = std::mem::take(&mut context);
            }
            at_fallback(msg.to_string(), clean_detail(&notes.join("\n")))
        })
        .collect()
}

/// Rótulo do teste após `.test.` (ex.: `a.test.foo` -> `foo`).
pub fn test_label(name: &str) -> &str {
    name.split_once(".test.").map(|(_, l)| l).unwrap_or(name)
}

/// Procura a linha (base 1) de `test "<label>"` em um texto-fonte Zig. O Zig
/// reporta o nome já sem escapes, então aspas e barras voltam à forma escrita;
/// linhas de comentário não contam.
pub fn find_test_line(source: &str, label: &str) -> Option<u32> {
    if source.is_empty() || label.is_empty() {
        return None;
    }
    let escaped = label.replace('\\', "\\\\").replace('"', "\\\"");
    let needle = format!("test \"{escaped}\"");
    source
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(&needle) && !l.trim_start().starts_with("//"))
        .map(|(i, _)| (i + 1) as u32)
}

/// Frame de stack: `arquivo:linha:coluna: 0x... in símbolo (módulo)`.
fn parse_frame(line: &str) -> Option<(String, u32, u32)> {
    let line = line.trim();
    let idx = line.find(": 0x")?;
    line[idx..].contains(" in ").then(|| split_location(&line[..idx]))?
}

fn is_frame_line(line: &str) -> bool {
    parse_frame(line).is_some() || line.trim().starts_with("???:?:?: 0x")
}

fn is_leak_line(line: &str) -> bool {
    line.trim_start().starts_with("[SafeAllocator] (err): leaked ")
}

fn split_leaks<'a>(lines: &'a [&'a str]) -> (&'a [&'a str], &'a [&'a str]) {
    let idx = lines.iter().position(|l| is_leak_line(l)).unwrap_or(lines.len());
    (&lines[..idx], &lines[idx..])
}

/// Extrai `[escopo] (err): ...` de uma linha de log (exceto `SafeAllocator`).
fn extract_err_log_line(line: &str) -> Option<&str> {
    if is_leak_line(line) {
        return None;
    }
    let (before, _) = line.split_once("] (err): ")?;
    let open = before.rfind('[')?;
    let scope = &before[open + 1..];
    (!scope.is_empty() && !scope.contains(']') && !scope.contains(' '))
        .then(|| line[open..].trim_end())
}

/// Extrai `(texto antes, mensagem)` de `...thread <id> panic: <mensagem>`.
fn split_panic_line(line: &str) -> Option<(&str, &str)> {
    let mut search = 0;
    while let Some(rel) = line[search..].find("thread ") {
        let pos = search + rel;
        let after = &line[pos + 7..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            if let Some(msg) = after[digits..].strip_prefix(" panic: ") {
                return Some((&line[..pos], msg.trim()));
            }
        }
        search = pos + 7;
    }
    None
}

fn join_detail(lines: &[&str], extra: &str) -> Option<String> {
    if extra.is_empty() {
        return clean_detail(&lines.join("\n"));
    }
    let mut parts = lines.to_vec();
    parts.push(extra);
    clean_detail(&parts.join("\n"))
}

/// Pasta pai de um caminho, descartando raiz `/` ou vazio.
fn parent_root(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "",
        Some(i) => &trimmed[..i],
    }
}

/// Contexto e operações comuns aos dois modos (arquivo solto e projeto).
struct TestCtx<'a> {
    fallback: &'a str,
    source: &'a str,
    tc_root: &'a str,
    proj_root: &'a str,
}

impl TestCtx<'_> {
    /// Se a raiz da toolchain ou a pasta do projeto aparece no meio de uma
    /// linha de frame (texto impresso sem quebra colado no primeiro frame),
    /// separa `(texto antes, frame a partir da raiz)`.
    fn split_glued_frame<'a>(&self, line: &'a str) -> Option<(&'a str, &'a str)> {
        let trimmed = line.trim();
        let idx = trimmed.find(": 0x")?;
        if !trimmed[idx..].contains(" in ") {
            return None;
        }
        let (file, _, _) = split_location(&trimmed[..idx])?;
        let roots = [self.tc_root, self.proj_root];
        for r in roots {
            let r = r.trim_end_matches('/');
            if !r.is_empty() && file.starts_with(r) && file.as_bytes().get(r.len()) == Some(&b'/') {
                return None;
            }
        }
        let mut best: Option<usize> = None;
        for r in roots {
            let r = r.trim_end_matches('/');
            if r.is_empty() {
                continue;
            }
            let needle = format!("{r}/");
            if let Some(pos) = file.rfind(&needle) {
                if pos > 0 {
                    best = Some(best.map_or(pos, |b| b.max(pos)));
                }
            }
        }
        let pos = best?;
        let lead = line.len() - line.trim_start().len();
        Some((&line[..lead + pos], &trimmed[pos..]))
    }

    /// Monta diagnóstico com o primeiro frame fora da toolchain; sem ele, tenta
    /// `test "<rótulo>"` no fonte (modo solto), primeiro frame ou `fallback:1:1`.
    fn diag_from_parts(
        &self,
        name: &str,
        message: String,
        detail: Option<String>,
        frame_lines: &[&str],
    ) -> Diagnostic {
        let frames: Vec<_> = frame_lines.iter().filter_map(|l| parse_frame(l)).collect();
        let (file, line, column) = frames
            .iter()
            .find(|(f, _, _)| self.tc_root.is_empty() || !f.starts_with(self.tc_root))
            .cloned()
            .or_else(|| find_test_line(self.source, test_label(name)).map(|l| (self.fallback.to_string(), l, 1)))
            .or_else(|| frames.into_iter().next())
            .unwrap_or_else(|| (self.fallback.to_string(), 1, 1));
        Diagnostic { file, line, column, message, detail, notes: Vec::new() }
    }

    /// Função única para montar diagnóstico a partir de um bloco de linhas:
    /// texto antes do primeiro frame vira `detail`, frames definem a posição.
    fn diag_from_lines(&self, name: &str, msg: String, lines: &[&str], extra: &str) -> Diagnostic {
        let ff = lines.iter().position(|l| is_frame_line(l)).unwrap_or(lines.len());
        if let Some((before, frame)) = lines.get(ff).and_then(|l| self.split_glued_frame(l)) {
            let mut pre = lines[..ff].to_vec();
            pre.push(before);
            let mut frames = Vec::with_capacity(lines.len() - ff);
            frames.push(frame);
            frames.extend_from_slice(&lines[ff + 1..]);
            return self.diag_from_parts(name, msg, join_detail(&pre, extra), &frames);
        }
        self.diag_from_parts(name, msg, join_detail(&lines[..ff], extra), &lines[ff..])
    }

    fn emit_leak(&self, name: &str, leak_lines: &[&str], out: &mut Vec<Diagnostic>) {
        if leak_lines.is_empty() {
            return;
        }
        let headers: Vec<&str> =
            leak_lines.iter().copied().filter(|l| is_leak_line(l)).map(str::trim).collect();
        let msg = format!("teste '{name}' vazou memória");
        if headers.is_empty() {
            out.push(self.diag_from_lines(name, msg, leak_lines, ""));
        } else {
            out.push(self.diag_from_parts(name, msg, clean_detail(&headers.join("\n")), leak_lines));
        }
    }

    fn emit_err_logs(&self, name: &str, lines: &[&str], out: &mut Vec<Diagnostic>) {
        let logs: Vec<&str> = lines.iter().filter_map(|l| extract_err_log_line(l)).collect();
        if !logs.is_empty() {
            let msg = format!("teste '{name}' registrou erro no log");
            out.push(self.diag_from_parts(name, msg, clean_detail(&logs.join("\n")), &[]));
        }
    }

    fn emit_crash(&self, name: &str, lines: &[&str], fallback: &str, unrun: usize, out: &mut Vec<Diagnostic>) {
        let unrun_msg = match unrun {
            0 => String::new(),
            1 => "1 teste não rodou".into(),
            n => format!("{n} testes não rodaram"),
        };
        if let Some((idx, (before, msg))) =
            lines.iter().enumerate().find_map(|(i, l)| split_panic_line(l).map(|p| (i, p)))
        {
            let mut pre = lines[..idx].to_vec();
            if !before.is_empty() {
                pre.push(before);
            }
            let title = format!("teste '{name}' derrubou o processo: {msg}");
            out.push(self.diag_from_parts(name, title, join_detail(&pre, &unrun_msg), &lines[idx + 1..]));
        } else {
            let title = format!("teste '{name}' derrubou o processo: {fallback}");
            out.push(self.diag_from_lines(name, title, lines, &unrun_msg));
        }
    }
}

// ---------------------------------------------------------------------------
// Modo arquivo solto (`zig test`)
// ---------------------------------------------------------------------------

/// Separa `nome...resto` depois de `N/M `. Entre os cortes em `...`, escolhe o
/// primeiro cujo rótulo (após `.test.`) aparece no fonte como `test "RÓTULO"`;
/// se nenhum aparecer, corta no primeiro `...`.
fn split_progress_name<'a>(after_num: &'a str, source_text: &str) -> Option<(&'a str, &'a str)> {
    let mut first: Option<(&'a str, &'a str)> = None;
    let mut start = 0;
    while let Some(rel) = after_num[start..].find("...") {
        let idx = start + rel;
        let (name, rest) = (&after_num[..idx], &after_num[idx + 3..]);
        if !name.is_empty() {
            if first.is_none() {
                first = Some((name, rest));
            }
            if let Some((_, label)) = name.split_once(".test.") {
                if find_test_line(source_text, label).is_some() {
                    return Some((name, rest));
                }
            }
        }
        start = idx + 1;
    }
    first
}

/// Linha de progresso válida: `N/M nome...resto`, só aceita se `N` for o
/// próximo número da sequência (começando em 1) e `M` for o mesmo total.
fn parse_progress<'a>(
    line: &'a str,
    expected: Option<(usize, usize)>,
    source_text: &str,
) -> Option<(usize, usize, &'a str, &'a str)> {
    let (n_str, rest) = line.split_once('/')?;
    let (m_str, after_space) = rest.split_once(' ')?;
    if !n_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (n, m): (usize, usize) = (n_str.parse().ok()?, m_str.parse().ok()?);
    if n == 0 || n > m || expected.map_or(n != 1, |(en, em)| n != en || m != em) {
        return None;
    }
    let (name, tail) = split_progress_name(after_space, source_text)?;
    Some((n, m, name, tail))
}

/// Linha final de resumo do `test_runner.zig` (só aparece após o último teste).
fn is_test_summary(line: &str, total: usize) -> bool {
    if let Some(n) = line.strip_prefix("All ").and_then(|r| r.strip_suffix(" tests passed.")) {
        return n.parse::<usize>() == Ok(total);
    }
    let Some((p, r)) = line.split_once(" passed; ") else { return false };
    let Some((s, r)) = r.split_once(" skipped; ") else { return false };
    let Some(f) = r.strip_suffix(" failed.") else { return false };
    matches!((p.parse::<usize>(), s.parse::<usize>(), f.parse::<usize>()), (Ok(p), Ok(s), Ok(f)) if p + s + f == total)
}

/// Separa `[texto antes]error: the following test command ...:` (o Zig pode
/// colar o rodapé na mesma linha do progresso ou da saída sem quebra).
fn split_test_cmd_footer(line: &str) -> Option<(&str, String)> {
    const MARK: &str = "error: the following test command ";
    let idx = line.rfind(MARK)?;
    let body = line[idx + MARK.len()..].strip_suffix(':')?;
    let reason = if let Some(sig) = body.strip_prefix("terminated with signal ") {
        format!("sinal {sig}")
    } else if let Some(code) = body.strip_prefix("failed with exit code ") {
        format!("código {code}")
    } else {
        return None;
    };
    Some((&line[..idx], reason))
}

/// Separa `[texto antes]FAIL (Erro)` no fim de uma linha.
fn split_fail_line(line: &str) -> Option<(&str, &str)> {
    let body = line.strip_suffix('\r').unwrap_or(line).strip_suffix(')')?;
    let idx = body.rfind("FAIL (")?;
    let err = &body[idx + 6..];
    (!err.is_empty() && !err.contains('(') && !err.contains(')')).then_some((&body[..idx], err))
}

/// Blocos por teste da saída do `zig test` (índice, total, nome, linhas), com o
/// sinal de que o resumo final apareceu e o motivo do rodapé de erro.
type ProgressBlocks<'a> = (Vec<(usize, usize, &'a str, Vec<&'a str>)>, bool, Option<String>);

fn progress_blocks<'a>(stderr: &'a str, source_text: &str) -> ProgressBlocks<'a> {
    let mut blocks: Vec<(usize, usize, &str, Vec<&str>)> = Vec::new();
    let mut expected: Option<(usize, usize)> = None;
    let (mut in_footer, mut saw_summary) = (false, false);
    let mut footer_reason: Option<String> = None;

    for raw in stderr.lines() {
        let (line, line_footer) = match split_test_cmd_footer(raw) {
            Some((before, reason)) => (before, Some(reason)),
            None => (raw, None),
        };
        if !in_footer && (line_footer.is_none() || !line.is_empty()) {
            if blocks.last().is_some_and(|b| b.0 == b.1 && is_test_summary(line, b.1)) {
                in_footer = true;
                saw_summary = true;
            } else if let Some((n, m, name, tail)) = parse_progress(line, expected, source_text) {
                expected = Some((n + 1, m));
                blocks.push((n, m, name, vec![tail]));
            } else if let Some(current) = blocks.last_mut() {
                current.3.push(line);
            }
        }
        if let Some(reason) = line_footer {
            footer_reason = Some(reason);
            in_footer = true;
        }
    }
    (blocks, saw_summary, footer_reason)
}

/// Diagnóstico do teste que estava rodando quando o `zig test` foi encerrado
/// por tempo: o último iniciado que não chegou a `OK`, `SKIP` ou `FAIL`.
/// `None` se nenhum teste estava em andamento (ex.: ainda compilando).
pub fn parse_hung_test(
    stderr: &str,
    source_file: &str,
    source_text: &str,
    reason: &str,
) -> Option<Diagnostic> {
    let (blocks, saw_summary, footer_reason) = progress_blocks(stderr, source_text);
    let (_, _, name, lines) = blocks.last()?;
    let finished = saw_summary
        || footer_reason.is_some()
        || lines.iter().any(|l| split_fail_line(l).is_some())
        || lines.last().is_some_and(|l| l.ends_with("OK") || l.ends_with("SKIP"));
    if finished {
        return None;
    }
    Some(Diagnostic {
        file: source_file.to_string(),
        line: find_test_line(source_text, test_label(name)).unwrap_or(1),
        column: 1,
        message: format!("teste '{name}' travou: {reason}"),
        detail: clean_detail(&lines.join("\n")),
        notes: Vec::new(),
    })
}

/// Falhas de teste em runtime no modo arquivo solto (`zig test`).
/// `source_text` é o conteúdo do arquivo-fonte (usado para desambiguar `...`
/// no nome do teste e localizar testes sem stack trace).
pub fn parse_test_failures(
    stderr: &str,
    source_file: &str,
    source_text: &str,
    toolchain_root: &str,
) -> Vec<Diagnostic> {
    let ctx = TestCtx {
        fallback: source_file,
        source: source_text,
        tc_root: toolchain_root,
        proj_root: parent_root(source_file),
    };
    let (blocks, saw_summary, footer_reason) = progress_blocks(stderr, source_text);

    let mut out = Vec::new();
    let last_idx = blocks.len().saturating_sub(1);
    for (i, (index, total, name, lines)) in blocks.iter().enumerate() {
        let (main, leak_lines) = split_leaks(lines);
        let first_frame = main.iter().position(|l| is_frame_line(l)).unwrap_or(main.len());
        let fail = main[..first_frame]
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .and_then(|fi| split_fail_line(main[fi]).map(|(p, e)| (fi, p, e)));

        if let Some((fi, prefix, err_name)) = fail {
            let detail = join_detail(&main[..fi], prefix);
            let msg = format!("teste '{name}' falhou: {err_name}");
            out.push(ctx.diag_from_parts(name, msg, detail, &main[fi + 1..]));
            ctx.emit_leak(name, leak_lines, &mut out);
        } else if i == last_idx
            && !saw_summary
            && (footer_reason.is_some() || main.iter().any(|l| split_panic_line(l).is_some()))
        {
            let reason = footer_reason.as_deref().unwrap_or("pânico");
            ctx.emit_crash(name, main, reason, total.saturating_sub(*index), &mut out);
        } else {
            ctx.emit_err_logs(name, main, &mut out);
            ctx.emit_leak(name, leak_lines, &mut out);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Modo projeto (`zig build test`)
// ---------------------------------------------------------------------------

enum BuildBlockKind {
    Failed,
    Leaked,
    Logged,
    Crashed(String),
    /// Passou do limite por teste (`--test-timeout`), com a duração.
    TimedOut(String),
}

/// Cabeçalho de erro de teste no `zig build test` (sempre na coluna 0).
fn parse_build_header(line: &str) -> Option<(&str, BuildBlockKind)> {
    let rest = line.strip_prefix("error: '")?;
    if let Some(name) = rest
        .strip_suffix("' failed:")
        .or_else(|| rest.strip_suffix("' failed without output"))
        .or_else(|| rest.strip_suffix("' errored"))
    {
        return Some((name, BuildBlockKind::Failed));
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((n, c)) = rest.strip_suffix(" allocations:").and_then(|r| r.rsplit_once("' leaked ")) {
        return digits(c).then_some((n, BuildBlockKind::Leaked));
    }
    if let Some((n, c)) = rest.strip_suffix(" errors:").and_then(|r| r.rsplit_once("' logged ")) {
        return digits(c).then_some((n, BuildBlockKind::Logged));
    }
    let core = rest.strip_suffix(" with stderr:").unwrap_or(rest);
    if let Some((n, limit)) = core.rsplit_once("' timed out after ") {
        return (!limit.is_empty()).then(|| (n, BuildBlockKind::TimedOut(limit.to_string())));
    }
    if let Some((n, sig)) = core.rsplit_once("' terminated with signal ") {
        return (!sig.is_empty()).then(|| (n, BuildBlockKind::Crashed(format!("sinal {sig}"))));
    }
    if let Some((n, code)) = core.rsplit_once("' exited with code ") {
        return (!code.is_empty()).then(|| (n, BuildBlockKind::Crashed(format!("código {code}"))));
    }
    None
}

/// Devolve ao bloco `cur` o fim da saída dele que foi parar no começo de `next`.
///
/// O `zig build` lê o stderr dos testes em pedaços: se o resultado de um teste
/// chega antes do fim do texto dele, o bloco sai cortado (até no meio de uma
/// linha) e o resto aparece no bloco seguinte. O frame `in test.<rótulo> (`
/// diz com certeza de quem é o trecho; sem ele, nada muda.
fn reclaim_spilled_output(name: &str, cur: &mut Vec<String>, next: &mut Vec<String>) {
    let own_frame = format!(" in test.{} (", test_label(name));
    let is_own = |l: &String| is_frame_line(l) && l.contains(&own_frame);
    if cur.iter().any(is_own) {
        return;
    }
    let Some(found) = next.iter().position(is_own) else { return };
    // Um trace completo segue até `_start`, se vier antes de outro teste.
    let end_frame = next[found + 1..]
        .iter()
        .take_while(|l| !l.contains(" in test."))
        .position(|l| is_frame_line(l) && l.contains(" in _start ("))
        .map_or(found, |p| found + 1 + p);
    // Depois do frame vêm a linha de código e a do `^`.
    let has_caret = next.get(end_frame + 2).is_some_and(|l| l.trim() == "^");
    let end = end_frame + if has_caret { 3 } else { 1 };
    let mut spilled = next.drain(..end);
    let cut_mid_line = match cur.last() {
        None => false,
        // Cortado ainda na mensagem, antes de qualquer frame.
        Some(_) if !cur.iter().any(|l| is_frame_line(l) || l.starts_with('/')) => true,
        Some(last) => last.starts_with('/') && !(is_frame_line(last) && last.ends_with(')')),
    };
    if cut_mid_line {
        if let (Some(last), Some(first)) = (cur.last_mut(), spilled.next()) {
            last.push_str(&first);
        }
    }
    cur.extend(spilled);
}

/// Falhas de teste do `zig build test`: cada bloco começa na coluna 0 com
/// `error: 'nome' ...` e o corpo vem indentado por 7 espaços.
pub fn parse_build_test_failures(
    stderr: &str,
    fallback_file: &str,
    toolchain_root: &str,
) -> Vec<Diagnostic> {
    let ctx = TestCtx {
        fallback: fallback_file,
        source: "",
        tc_root: toolchain_root,
        proj_root: parent_root(fallback_file),
    };
    let mut blocks: Vec<(&str, BuildBlockKind, Vec<&str>)> = Vec::new();
    let mut active = false;
    for line in stderr.lines() {
        if let Some((name, kind)) = parse_build_header(line) {
            blocks.push((name, kind, Vec::new()));
            active = true;
        } else if !line.is_empty() && !line.starts_with(' ') {
            active = false;
        } else if active {
            if let Some(cur) = blocks.last_mut() {
                cur.2.push(line);
            }
        }
    }

    // Remove a indentação fixa de 7 espaços do `zig build`, preservando o resto.
    let mut bodies: Vec<Vec<String>> = blocks
        .iter()
        .map(|(_, _, lines)| {
            lines
                .iter()
                .map(|l| l.strip_prefix("       ").unwrap_or(if l.trim().is_empty() { "" } else { l }))
                .map(String::from)
                .collect()
        })
        .collect();
    for i in 1..bodies.len() {
        let (head, tail) = bodies.split_at_mut(i);
        reclaim_spilled_output(blocks[i - 1].0, &mut head[i - 1], &mut tail[0]);
    }

    let mut out = Vec::new();
    for ((name, kind, _), body) in blocks.iter().zip(&bodies) {
        let stripped: Vec<&str> = body.iter().map(String::as_str).collect();
        match kind {
            BuildBlockKind::Failed => {
                let (main, leaks) = split_leaks(&stripped);
                out.push(ctx.diag_from_lines(name, format!("teste '{name}' falhou"), main, ""));
                ctx.emit_leak(name, leaks, &mut out);
            }
            BuildBlockKind::Leaked => {
                let (pre, leaks) = split_leaks(&stripped);
                ctx.emit_err_logs(name, pre, &mut out);
                ctx.emit_leak(name, if leaks.is_empty() { &stripped } else { leaks }, &mut out);
            }
            BuildBlockKind::Logged => {
                let msg = format!("teste '{name}' registrou erro no log");
                out.push(ctx.diag_from_lines(name, msg, &stripped, ""));
            }
            BuildBlockKind::Crashed(reason) => ctx.emit_crash(name, &stripped, reason, 0, &mut out),
            BuildBlockKind::TimedOut(limit) => {
                let msg = format!("teste '{name}' travou: tempo limite de {limit} por teste estourado");
                out.push(ctx.diag_from_lines(name, msg, &stripped, ""));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPILE_STDERR: &str = "\
bad.zig:2:19: error: type 'u8' cannot represent integer value '300'
    const x: u8 = 300;
                  ^~~
referenced by:
    callMain [inlined]: /tc/zig-0.17.1/lib/std/start.zig:788:64
error: the following command failed with exit code 1:
";

    #[test]
    fn parse_compile_errors_extracts_location_and_message() {
        let diags = parse_compile_errors(COMPILE_STDERR, "/tc");
        assert_eq!(diags.len(), 1);
        assert_eq!(
            diags[0],
            Diagnostic {
                file: "bad.zig".into(),
                line: 2,
                column: 19,
                message: "type 'u8' cannot represent integer value '300'".into(),
                detail: None,
                notes: Vec::new(),
            }
        );
    }

    /// Saída real do Zig 0.17.1 com `-freference-trace`.
    #[test]
    fn erro_dentro_da_std_aponta_para_a_linha_do_usuario() {
        let erro = |linha: u32| {
            format!(
                "/tc/lib/std/Io/Writer.zig:1935:5: error: invalid format string 's' for type 'comptime_int'\n    @compileError(\"x\");\n    ^~~\nreferenced by:\n    printValue__func_8: /tc/lib/std/Io/Writer.zig:1271:40\n    f [inlined]: src/m.zig:{linha}:20\n    main: src/m.zig:2:5\n    start: /tc/lib/std/std.zig:114:27\n\n"
            )
        };
        // Dois usos errados: um diagnóstico para cada linha, sem repetir.
        let diags = parse_compile_errors(&format!("{}{}{}", erro(6), erro(9), erro(6)), "/tc");
        let locs: Vec<_> = diags.iter().map(|d| (d.file.as_str(), d.line, d.column)).collect();
        assert_eq!(locs, [("src/m.zig", 6, 20), ("src/m.zig", 9, 20)]);
        assert_eq!((diags[0].notes[0].line, diags[0].notes[0].message.as_str()), (1935, RAISED_HERE));

        // Sem frame do usuário: vale a nota que aponta para o arquivo dele.
        let sem_main = "/tc/lib/std/start.zig:787:43: error: root source file struct 'v' has no member named 'main'\nv.zig:1:1: note: struct declared here\nreferenced by:\n    start: /tc/lib/std/std.zig:114:27\n";
        let d = &parse_compile_errors(sem_main, "/tc")[0];
        assert_eq!((d.file.as_str(), d.line), ("v.zig", 1));

        // Erro no código do usuário não muda de lugar.
        let dele = "m.zig:3:1: error: x\nreferenced by:\n    main: m.zig:9:9\n";
        let d = &parse_compile_errors(dele, "/tc")[0];
        assert_eq!((d.line, d.notes.len()), (3, 0));
    }

    #[test]
    fn teste_travado_e_nomeado_nos_dois_modos() {
        let src = "test \"ok\" {}\ntest \"falha\" {}\ntest \"trava\" {}\n";
        let inicio = "1/4 m.test.ok...OK\n2/4 m.test.falha...FAIL (Ruim)\n";
        let d = parse_hung_test(&format!("{inicio}3/4 m.test.trava...cheguei\n"), "/m.zig", src, "R").unwrap();
        assert_eq!((d.line, d.message.as_str()), (3, "teste 'm.test.trava' travou: R"));
        assert_eq!(d.detail.as_deref(), Some("cheguei"));
        // Compilando, entre um teste e outro ou já no fim: ninguém a acusar.
        for s in ["", inicio, "1/4 m.test.ok...OK\n", "1/1 m.test.ok...OK\nAll 1 tests passed.\n"] {
            assert_eq!(parse_hung_test(s, "/m.zig", src, "R"), None, "{s}");
        }

        let stderr = "error: 'm.test.trava' timed out after 3.2s with stderr:\n       cheguei\nfailed command: x\n";
        let diags = parse_build_test_failures(stderr, "/p/build.zig", "/tc");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "teste 'm.test.trava' travou: tempo limite de 3.2s por teste estourado");
        assert_eq!(diags[0].detail.as_deref(), Some("cheguei"));
    }

    #[test]
    fn erro_identico_de_dois_executaveis_aparece_uma_vez() {
        let erro = "src/c.zig:1:33: error: ruim\nsrc/c.zig:2:1: note: aqui\n";
        let outro = "src/c.zig:1:33: error: outro\n";
        let diags = parse_compile_errors(&format!("{erro}{erro}{outro}"), "/tc");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(diags[0].notes.len(), 1);
    }

    #[test]
    fn parse_compile_errors_ignores_notes_and_unlocated_errors() {
        let stderr = "\
good.zig:1:1: note: struct declared here
error: the following command failed with exit code 1:
";
        assert!(parse_compile_errors(stderr, "/tc").is_empty());
    }

    #[test]
    fn split_location_tolerates_colon_in_path() {
        assert_eq!(
            split_location("/dir:estranho/arq.zig:10:5"),
            Some(("/dir:estranho/arq.zig".into(), 10, 5))
        );
        assert_eq!(split_location("arq.zig:10"), None);
    }

    const TEST_STDERR: &str = "\
1/1 badtest.test.falha...FAIL (TestUnexpectedResult)
/tc/zig-0.17.1/lib/std/testing.zig:584:14: 0x12511f9 in expect (std.zig)
    if (!ok) return error.TestUnexpectedResult;
             ^
/proj/badtest.zig:3:5: 0x1251269 in test.falha (badtest.zig)
    try std.testing.expect(1 + 1 == 3);
    ^
0 passed; 0 skipped; 1 failed.
error: the following test command failed with exit code 1:
";

    #[test]
    fn parse_test_failures_prefers_user_frame() {
        let diags = parse_test_failures(TEST_STDERR, "/proj/badtest.zig", "", "/tc/zig-0.17.1");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/badtest.zig");
        assert_eq!(diags[0].line, 3);
        assert_eq!(diags[0].column, 5);
        assert!(diags[0].message.contains("TestUnexpectedResult"), "{}", diags[0].message);
        assert!(diags[0].message.contains("badtest.test.falha"));
    }

    #[test]
    fn parse_test_failures_without_frames_falls_back_to_source() {
        let stderr = "1/1 t.test.x...FAIL (TestUnexpectedResult)\n0 passed; 0 skipped; 1 failed.\n";
        let diags = parse_test_failures(stderr, "/proj/t.zig", "", "/tc");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/t.zig");
        assert_eq!(diags[0].line, 1);
    }

    #[test]
    fn parse_test_failures_ignores_passing_output() {
        let stderr = "1/1 good.test.ok...OK\nAll 1 tests passed.\n";
        assert!(parse_test_failures(stderr, "/proj/good.zig", "", "/tc").is_empty());
    }

    const BUILD_TEST_STDERR: &str = "\
test
+- run test 0 pass, 1 fail (1 total)
error: 'main.test.falha de proposito' failed:
       /tc/zig-0.17.1/lib/std/testing.zig:584:14: 0x12511f9 in expect (std.zig)
           if (!ok) return error.TestUnexpectedResult;
                    ^
       /proj/src/main.zig:4:5: 0x1251269 in test.falha de proposito (main.zig)
           try std.testing.expect(1 + 1 == 3);
           ^
failed command: /tmp/local/o/abc/test --cache-dir=/tmp/local --seed=0x1 --listen=-

Build Summary: 1/3 steps succeeded (1 failed); 0/1 tests passed (1 failed)
test transitive failure
+- run test 0 pass, 1 fail (1 total)
";

    #[test]
    fn parse_build_test_failures_locates_user_frame() {
        let diags = parse_build_test_failures(BUILD_TEST_STDERR, "/proj/build.zig", "/tc/zig-0.17.1");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/src/main.zig");
        assert_eq!(diags[0].line, 4);
        assert_eq!(diags[0].column, 5);
        assert!(diags[0].message.contains("falha de proposito"), "{}", diags[0].message);
    }

    #[test]
    fn parse_build_test_failures_ignores_passing_build() {
        let stderr = "Build Summary: 3/3 steps succeeded; 1/1 tests passed\n";
        assert!(parse_build_test_failures(stderr, "/proj/build.zig", "/tc").is_empty());
    }

    /// Saída real do `zig build test` sob carga: o trace de `igual` foi cortado
    /// no meio da linha e terminou dentro do bloco do teste seguinte.
    #[test]
    fn trace_cortado_pelo_zig_volta_para_o_teste_certo() {
        let montar = |corte: &str, resto: &str, segundo: &str, fim: &str| {
            format!(
                "error: 'main.test.igual' failed:\n{corte}\n\
                 error: 'main.test.{segundo}:\n       {resto}\n\
                 \x20      /proj/src/main.zig:3:5: 0x125136b in test.igual (main.zig)\n\
                 \x20          try std.testing.expectEqual(3, 2);\n\
                 \x20          ^\n{fim}"
            )
        };
        let inteiro = "       expected 3, found 2\n       /tc/lib/std/testing.zig:93:17: 0x12512b4 in expectEqualInner__func_96";
        let vaza = "       [SafeAllocator] (err): leaked [addr: 7f, len: 10 (0xa) align: 1] allocated at: \n       /proj/src/main.zig:6:40: 0x1251206 in test.vaza (main.zig)\n";
        let stderr = montar(inteiro, "1 (std.zig)", "vaza' leaked 1 allocations", vaza);
        let diags = parse_build_test_failures(&stderr, "/proj/build.zig", "/tc");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!((diags[0].file.as_str(), diags[0].line), ("/proj/src/main.zig", 3));
        assert_eq!(diags[0].detail.as_deref(), Some("expected 3, found 2"));
        assert_eq!(diags[1].line, 6);

        // Cortado ainda na mensagem, e o teste seguinte também falha: cada um
        // fica com a própria linha e a própria mensagem.
        let outro = "       expected 8, found 9\n       /proj/src/main.zig:9:5: 0x1 in test.b (main.zig)\n";
        let resto = "nd 2\n       /tc/lib/std/testing.zig:93:17: 0x12 in expectEqualInner (std.zig)";
        let stderr = montar("       expected 3, fou", resto, "b' failed", outro);
        let diags = parse_build_test_failures(&stderr, "/proj/build.zig", "/tc");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(diags[0].line, 3);
        assert_eq!(diags[0].detail.as_deref(), Some("expected 3, found 2"));
        assert_eq!(diags[1].line, 9);
        assert_eq!(diags[1].detail.as_deref(), Some("expected 8, found 9"));
    }

    #[test]
    fn erro_de_link_sem_localizacao_traz_simbolo_e_referencias() {
        let stderr = "\
install
+- install app
   +- compile exe app debug native 2 errors
error: undefined symbol: naoexiste
    note: referenced by main.o:main.main
error: undefined symbol: naoexiste
    note: referenced by main.o:.debug_info
error: 2 compilation errors
failed command: /tc/zig build-exe

Build Summary: 0/3 steps succeeded (1 failed)
";
        let diags = parse_unlocated_errors(stderr, "/proj/build.zig", "/tc");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "undefined symbol: naoexiste");
        assert_eq!(
            diags[0].detail.as_deref(),
            Some("note: referenced by main.o:main.main\nnote: referenced by main.o:.debug_info")
        );
    }

    #[test]
    fn panico_no_build_zig_aponta_para_a_linha_do_usuario() {
        let stderr = "\
info: all dependencies used by build.zig must be declared in corresponding build.zig.zon
panic: no dependency named foo
/tc/lib/std/Build.zig:1919:35: 0x12e1a34 in findPkgHashOrFatal (std.zig)
    if (b.pkg_hash.len == 0) panic(\"no dependency named {s}\", .{name});
/proj/build.zig:3:21: 0x12c0ea2 in build (build.zig)
error: configure command terminated with signal ABRT: /cache/configurer
";
        let diags = parse_unlocated_errors(stderr, "/proj/build.zig", "/tc");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!((diags[0].line, diags[0].column), (3, 21));
        assert_eq!(diags[0].message, "pânico: no dependency named foo");
        assert!(diags[0].detail.as_deref().unwrap().contains("build.zig.zon"));
    }

    #[test]
    fn comando_do_build_que_falha_traz_a_saida_e_o_comando() {
        let stderr = "\
falhei
install
+- run sh failure
error: process exited with code 3
failed command: sh -c \"exit 3\"

Build Summary: 0/2 steps succeeded (1 failed)
";
        let diags = parse_unlocated_errors(stderr, "/proj/build.zig", "/tc");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "process exited with code 3");
        assert_eq!(diags[0].detail.as_deref(), Some("falhei\nfailed command: sh -c \"exit 3\""));
        // Só frases genéricas: nada a dizer, o chamador usa o recuo dele.
        let vazio = "error: the following command failed with exit code 1:\n";
        assert!(parse_unlocated_errors(vazio, "/a.zig", "/tc").is_empty());
    }

    #[test]
    fn find_test_line_acha_nome_com_aspas_e_ignora_comentario() {
        let src = "// test \"com \\\"aspas\\\"\"\ntest \"com \\\"aspas\\\"\" {}\n";
        assert_eq!(find_test_line(src, "com \"aspas\""), Some(2));
    }

    #[test]
    fn diagnostic_serializes_with_english_field_names() {
        let d = Diagnostic {
            file: "a.zig".into(),
            line: 2,
            column: 3,
            message: "erro".into(),
            detail: None,
            notes: Vec::new(),
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, r#"{"file":"a.zig","line":2,"column":3,"message":"erro"}"#);
    }

    #[test]
    fn diagnostic_serializes_detail_and_notes_when_present() {
        let d = Diagnostic {
            file: "a.zig".into(),
            line: 5,
            column: 1,
            message: "erro".into(),
            detail: Some("expected 3, found 2".into()),
            notes: vec![Note {
                file: "a.zig".into(),
                line: 2,
                column: 12,
                message: "declared here".into(),
            }],
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(
            json,
            r#"{"file":"a.zig","line":5,"column":1,"message":"erro","detail":"expected 3, found 2","notes":[{"file":"a.zig","line":2,"column":12,"message":"declared here"}]}"#
        );
    }

    // -----------------------------------------------------------------------
    // Testes com todas as amostras reais de tests/amostras/*
    // -----------------------------------------------------------------------

    const TC_ROOT: &str = "/opt/toolchain";

    const TEXTO_DIFF: &str = "\
====== expected this output: =========
ola mundo␃

======== instead found this: =========
ola mundao␃

======================================
First difference occurs on line 1:
expected:
ola mundo
        ^ ('\\x6f')
found:
ola mundao
        ^ ('\\x61')";

    #[test]
    fn amostra_compilacao_notas() {
        let stderr = include_str!("../tests/amostras/compilacao_notas.txt");
        let diags = parse_compile_errors(stderr, "/tc");
        assert_eq!(
            diags,
            vec![
                Diagnostic {
                    file: "e.zig".into(),
                    line: 5,
                    column: 25,
                    message: "expected type 'u32', found '[]const u8'".into(),
                    detail: None,
                    notes: vec![Note {
                        file: "e.zig".into(),
                        line: 2,
                        column: 12,
                        message: "parameter type declared here".into(),
                    }],
                },
                Diagnostic {
                    file: "e.zig".into(),
                    line: 8,
                    column: 29,
                    message: "type 'u8' cannot represent integer value '300'".into(),
                    detail: None,
                    notes: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn amostra_solto_falhas() {
        let stderr = include_str!("../tests/amostras/solto_falhas.txt");
        let diags = parse_test_failures(stderr, "/tmp/anvil-exemplo/solto/t.zig", "", TC_ROOT);
        assert_eq!(
            diags,
            vec![
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/t.zig".into(),
                    line: 7,
                    column: 16,
                    message: "teste 't.test.igual' falhou: TestExpectedEqual".into(),
                    detail: Some("expected 3, found 2".into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/t.zig".into(),
                    line: 8,
                    column: 16,
                    message: "teste 't.test.texto' falhou: TestExpectedEqual".into(),
                    detail: Some(TEXTO_DIFF.into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/t.zig".into(),
                    line: 4,
                    column: 16,
                    message: "teste 't.test.erro' falhou: GrandeDemais".into(),
                    detail: None,
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/t.zig".into(),
                    line: 10,
                    column: 50,
                    message: "teste 't.test.vaza' vazou memória".into(),
                    detail: Some(
                        "[SafeAllocator] (err): leaked [addr: 7f80ad07c010, len: 10 (0xa) align: 1] allocated at:"
                            .into()
                    ),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/t.zig".into(),
                    line: 11,
                    column: 96,
                    message: "teste 't.test.panico' derrubou o processo: index out of bounds: index 5, len 2"
                        .into(),
                    detail: None,
                    notes: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn amostra_projeto_falhas() {
        let stderr = include_str!("../tests/amostras/projeto_falhas.txt");
        let diags = parse_build_test_failures(
            stderr,
            "/tmp/anvil-exemplo/proj/build.zig",
            TC_ROOT,
        );
        assert_eq!(
            diags,
            vec![
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 8,
                    column: 16,
                    message: "teste 'main.test.igual' falhou".into(),
                    detail: Some("expected 3, found 2".into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 9,
                    column: 16,
                    message: "teste 'main.test.texto' falhou".into(),
                    detail: Some(TEXTO_DIFF.into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 4,
                    column: 16,
                    message: "teste 'main.test.erro' falhou".into(),
                    detail: None,
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 11,
                    column: 50,
                    message: "teste 'main.test.vaza' vazou memória".into(),
                    detail: Some(
                        "[SafeAllocator] (err): leaked [addr: 7ff23847c010, len: 10 (0xa) align: 1] allocated at:"
                            .into()
                    ),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 12,
                    column: 96,
                    message: "teste 'main.test.panico' derrubou o processo: index out of bounds: index 5, len 2"
                        .into(),
                    detail: None,
                    notes: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn amostra_projeto_sem_panico() {
        let stderr = include_str!("../tests/amostras/projeto_sem_panico.txt");
        let diags = parse_build_test_failures(
            stderr,
            "/tmp/anvil-exemplo/proj/build.zig",
            TC_ROOT,
        );
        assert_eq!(
            diags,
            vec![
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 8,
                    column: 16,
                    message: "teste 'main.test.igual' falhou".into(),
                    detail: Some("expected 3, found 2".into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 9,
                    column: 16,
                    message: "teste 'main.test.texto' falhou".into(),
                    detail: Some(TEXTO_DIFF.into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 4,
                    column: 16,
                    message: "teste 'main.test.erro' falhou".into(),
                    detail: None,
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/proj/src/main.zig".into(),
                    line: 11,
                    column: 50,
                    message: "teste 'main.test.vaza' vazou memória".into(),
                    detail: Some(
                        "[SafeAllocator] (err): leaked [addr: 7f99c4c7c010, len: 10 (0xa) align: 1] allocated at:"
                            .into()
                    ),
                    notes: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn amostra_solto_log() {
        let stderr = include_str!("../tests/amostras/solto_log.txt");
        let fonte = "const std = @import(\"std\");\ntest \"registra\" {\n    std.log.err(\"deu ruim: {d}\", .{7});\n}\ntest \"ok\" {}\n";
        let diags = parse_test_failures(stderr, "/tmp/anvil-exemplo/solto/l.zig", fonte, TC_ROOT);
        assert_eq!(
            diags,
            vec![Diagnostic {
                file: "/tmp/anvil-exemplo/solto/l.zig".into(),
                line: 2,
                column: 1,
                message: "teste 'l.test.registra' registrou erro no log".into(),
                detail: Some("[default] (err): deu ruim: 7".into()),
                notes: Vec::new(),
            }]
        );
    }

    #[test]
    fn amostra_projeto_log() {
        let stderr = include_str!("../tests/amostras/projeto_log.txt");
        let diags = parse_build_test_failures(
            stderr,
            "/tmp/anvil-exemplo/proj/build.zig",
            TC_ROOT,
        );
        assert_eq!(
            diags,
            vec![Diagnostic {
                file: "/tmp/anvil-exemplo/proj/build.zig".into(),
                line: 1,
                column: 1,
                message: "teste 'main.test.registra' registrou erro no log".into(),
                detail: Some("[default] (err): deu ruim: 7".into()),
                notes: Vec::new(),
            }]
        );
    }

    #[test]
    fn amostra_solto_variados() {
        let stderr = include_str!("../tests/amostras/solto_variados.txt");
        let fonte = concat!(
            "const std = @import(\"std\");\n",
            "test \"imprime e falha\" { std.debug.print(\"sem quebra de linha\", .{}); try std.testing.expect(false); }\n",
            "test \"pula\" { return error.SkipZigTest; }\n",
            "test \"nome com ... pontos\" { try std.testing.expectEqualSlices(u8, &.{ 1, 2, 3 }, &.{ 1, 9, 3 }); }\n",
            "test \"ok\" {}\n",
        );
        let diags = parse_test_failures(stderr, "/tmp/anvil-exemplo/solto/v.zig", fonte, TC_ROOT);
        let slices_diff = "\
slices differ. first difference occurs at index 1 (0x1)

============ expected this output: =============  len: 3 (0x3)

01 02 03                                          ...

============= instead found this: ==============  len: 3 (0x3)

01 09 03                                          .␉.

================================================";
        assert_eq!(
            diags,
            vec![
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/v.zig".into(),
                    line: 2,
                    column: 71,
                    message: "teste 'v.test.imprime e falha' falhou: TestUnexpectedResult".into(),
                    detail: Some("sem quebra de linha".into()),
                    notes: Vec::new(),
                },
                Diagnostic {
                    file: "/tmp/anvil-exemplo/solto/v.zig".into(),
                    line: 4,
                    column: 30,
                    message: "teste 'v.test.nome com ... pontos' falhou: TestExpectedEqual".into(),
                    detail: Some(slices_diff.into()),
                    notes: Vec::new(),
                },
            ]
        );
    }

    // -----------------------------------------------------------------------
    // Casos de borda e regressões dos defeitos da revisão
    // -----------------------------------------------------------------------

    #[test]
    fn exit_colado_na_linha_de_progresso_ou_saida_vira_queda_com_restantes() {
        let fonte = "const std = @import(\"std\");\ntest \"ok\" {}\ntest \"sai\" { std.process.exit(3); }\ntest \"nunca\" {}\n";
        let colado = "\
1/3 b.test.ok...OK
2/3 b.test.sai...error: the following test command failed with exit code 3:
/tmp/cache/o/abc/test --seed=0x1
";
        let d1 = parse_test_failures(colado, "/proj/b.zig", fonte, TC_ROOT);
        assert_eq!(
            d1,
            vec![Diagnostic {
                file: "/proj/b.zig".into(),
                line: 3,
                column: 1,
                message: "teste 'b.test.sai' derrubou o processo: código 3".into(),
                detail: Some("1 teste não rodou".into()),
                notes: Vec::new(),
            }]
        );

        let com_texto = "\
1/4 b.test.ok...OK
2/4 b.test.sai...saindo sem quebraerror: the following test command failed with exit code 3:
/tmp/cache/o/abc/test --seed=0x1
";
        let d2 = parse_test_failures(com_texto, "/proj/b.zig", fonte, TC_ROOT);
        assert_eq!(
            d2,
            vec![Diagnostic {
                file: "/proj/b.zig".into(),
                line: 3,
                column: 1,
                message: "teste 'b.test.sai' derrubou o processo: código 3".into(),
                detail: Some("saindo sem quebra\n2 testes não rodaram".into()),
                notes: Vec::new(),
            }]
        );
    }

    #[test]
    fn texto_impresso_com_reticencias_nao_corrompe_nome_do_teste() {
        let fonte = "const std = @import(\"std\");\ntest \"imprime pontos\" {\n    std.debug.print(\"carregando... 50%... \", .{});\n    try std.testing.expect(false);\n}\n";
        let stderr = "\
1/1 a.test.imprime pontos...carregando... 50%... FAIL (TestUnexpectedResult)
/proj/a.zig:4:5: 0x1 in test.imprime pontos (a.zig)
0 passed; 0 skipped; 1 failed.
";
        for src in [fonte, ""] {
            let diags = parse_test_failures(stderr, "/proj/a.zig", src, TC_ROOT);
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].message, "teste 'a.test.imprime pontos' falhou: TestUnexpectedResult");
            assert_eq!(diags[0].detail.as_deref(), Some("carregando... 50%..."));
            assert_eq!(diags[0].line, 4);
        }
    }

    #[test]
    fn solto_log_localiza_declaracao_do_teste_no_proprio_arquivo() {
        let stderr = include_str!("../tests/amostras/solto_log.txt");
        let fonte = "const std = @import(\"std\");\n\n// comentario\ntest \"ok\" {}\ntest \"registra\" {\n    std.log.err(\"deu ruim: {d}\", .{7});\n}\n";
        let diags = parse_test_failures(stderr, "/proj/l.zig", fonte, TC_ROOT);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/l.zig");
        assert_eq!(diags[0].line, 5);
        assert_eq!(diags[0].column, 1);
        assert_eq!(diags[0].message, "teste 'l.test.registra' registrou erro no log");
    }

    #[test]
    fn detalhe_corta_em_2000_caracteres_utf8_com_sufixo() {
        let exato = "é".repeat(2000);
        assert_eq!(clean_detail(&exato).as_deref(), Some(exato.as_str()));

        let longo = "é".repeat(2500);
        let cortado = clean_detail(&longo).unwrap();
        assert_eq!(cortado.chars().count(), 2000);
        assert!(cortado.ends_with("... [cortado]"));
        assert!(cortado.starts_with(&"é".repeat(1987)));
    }

    #[test]
    fn falha_e_vazamento_no_mesmo_teste_geram_dois_diagnosticos() {
        let solto = "\
1/1 t.test.dois...expected 3, found 2
FAIL (TestExpectedEqual)
/opt/toolchain/zig-0.17.1/lib/std/testing.zig:93:17: 0x1 in expectEqualInner (std.zig)
    return error.TestExpectedEqual;
    ^
/proj/t.zig:5:5: 0x2 in test.dois (t.zig)
    try std.testing.expectEqual(@as(u32, 3), 2);
    ^
[SafeAllocator] (err): leaked [addr: 1, len: 16 (0x10) align: 1] allocated at: 
/proj/t.zig:4:50: 0x3 in test.dois (t.zig)
    _ = try std.testing.allocator.alloc(u8, 16);
                                                 ^
/opt/toolchain/zig-0.17.1/lib/compiler/test_runner.zig:295:25: 0x4 in mainTerminal (test_runner.zig)
0 passed; 0 skipped; 1 failed.
1 tests leaked memory.
error: the following test command failed with exit code 1:
";
        let ds = parse_test_failures(solto, "/proj/t.zig", "", TC_ROOT);
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].line, 5);
        assert_eq!(ds[0].message, "teste 't.test.dois' falhou: TestExpectedEqual");
        assert_eq!(ds[0].detail.as_deref(), Some("expected 3, found 2"));
        assert_eq!(ds[1].line, 4);
        assert_eq!(ds[1].message, "teste 't.test.dois' vazou memória");
        assert_eq!(
            ds[1].detail.as_deref(),
            Some("[SafeAllocator] (err): leaked [addr: 1, len: 16 (0x10) align: 1] allocated at:")
        );

        let projeto = "\
error: 'main.test.dois' failed:
       expected 3, found 2
       /opt/toolchain/zig-0.17.1/lib/std/testing.zig:93:17: 0x1 in expectEqualInner (std.zig)
           return error.TestExpectedEqual;
           ^
       /proj/src/main.zig:5:5: 0x2 in test.dois (main.zig)
           try std.testing.expectEqual(@as(u32, 3), 2);
           ^
       [SafeAllocator] (err): leaked [addr: 1, len: 16 (0x10) align: 1] allocated at: 
       /proj/src/main.zig:4:50: 0x3 in test.dois (main.zig)
           _ = try std.testing.allocator.alloc(u8, 16);
                                                        ^
       /opt/toolchain/zig-0.17.1/lib/compiler/test_runner.zig:143:68: 0x4 in mainServer (test_runner.zig)
failed command: /tmp/test --listen=-
";
        let dp = parse_build_test_failures(projeto, "/proj/build.zig", TC_ROOT);
        assert_eq!(dp.len(), 2);
        assert_eq!(dp[0].line, 5);
        assert_eq!(dp[0].message, "teste 'main.test.dois' falhou");
        assert_eq!(dp[0].detail.as_deref(), Some("expected 3, found 2"));
        assert_eq!(dp[1].line, 4);
        assert_eq!(dp[1].message, "teste 'main.test.dois' vazou memória");
        assert_eq!(
            dp[1].detail.as_deref(),
            Some("[SafeAllocator] (err): leaked [addr: 1, len: 16 (0x10) align: 1] allocated at:")
        );
    }

    #[test]
    fn panico_no_solto_informa_quantos_testes_nao_rodaram() {
        let stderr_varios = "\
1/5 t.test.ok...OK
2/5 t.test.boom...thread 99 panic: unreachable
/proj/t.zig:6:5: 0x1 in test.boom (t.zig)
    unreachable;
    ^
error: the following test command terminated with signal ABRT:
/tmp/test
";
        let d1 = parse_test_failures(stderr_varios, "/proj/t.zig", "", TC_ROOT);
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].line, 6);
        assert_eq!(d1[0].message, "teste 't.test.boom' derrubou o processo: unreachable");
        assert_eq!(d1[0].detail.as_deref(), Some("3 testes não rodaram"));

        let stderr_um = "\
1/2 t.test.boom...antes
thread 99 panic: boom
/proj/t.zig:3:5: 0x1 in test.boom (t.zig)
error: the following test command terminated with signal ABRT:
/tmp/test
";
        let d2 = parse_test_failures(stderr_um, "/proj/t.zig", "", TC_ROOT);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].detail.as_deref(), Some("antes\n1 teste não rodou"));
    }

    #[test]
    fn nomes_com_espacos_dois_pontos_aspas_e_reticencias() {
        let fonte = "test \"caso 'A': x ... y\" {}\n";
        let solto = "\
1/1 t.test.caso 'A': x ... y...expected 1, found 2
FAIL (TestExpectedEqual)
/proj/t.zig:3:5: 0x1 in test.caso 'A': x ... y (t.zig)
0 passed; 0 skipped; 1 failed.
";
        let ds = parse_test_failures(solto, "/proj/t.zig", fonte, TC_ROOT);
        assert_eq!(ds.len(), 1);
        assert_eq!(
            ds[0].message,
            "teste 't.test.caso 'A': x ... y' falhou: TestExpectedEqual"
        );
        assert_eq!(ds[0].detail.as_deref(), Some("expected 1, found 2"));

        let projeto = "\
error: 'main.test.caso 'A': x ... y' failed:
       expected 1, found 2
       /proj/src/main.zig:3:5: 0x1 in test.caso 'A': x ... y (main.zig)
error: 'main.test.vaza 'B': ...' leaked 1 allocations:
       [SafeAllocator] (err): leaked [addr: 1, len: 4 (0x4) align: 1] allocated at: 
       /proj/src/main.zig:7:5: 0x2 in test.vaza 'B': ... (main.zig)
error: 'main.test.log 'C': ...' logged 1 errors:
       [default] (err): falhou
error: 'main.test.crash 'D': ...' terminated with signal ABRT with stderr:
       thread 1 panic: oops
       /proj/src/main.zig:9:5: 0x3 in test.crash 'D': ... (main.zig)
failed command: /tmp/test
";
        let dp = parse_build_test_failures(projeto, "/proj/build.zig", TC_ROOT);
        assert_eq!(dp.len(), 4);
        assert_eq!(dp[0].message, "teste 'main.test.caso 'A': x ... y' falhou");
        assert_eq!(dp[1].message, "teste 'main.test.vaza 'B': ...' vazou memória");
        assert_eq!(dp[2].message, "teste 'main.test.log 'C': ...' registrou erro no log");
        assert_eq!(
            dp[3].message,
            "teste 'main.test.crash 'D': ...' derrubou o processo: oops"
        );
    }

    #[test]
    fn progresso_falso_impresso_por_teste_nao_cria_teste_falso() {
        let stderr = "\
1/3 t.test.imprime_progresso...
1/3 falso...FAIL (Falso1)
3/3 falso...FAIL (Falso2)
2/9 falso...FAIL (Falso3)
OK
2/3 t.test.real...expected 1, found 2
99/99 outro...FAIL (Falso4)
FAIL (TestExpectedEqual)
/proj/t.zig:10:5: 0x1 in test.real (t.zig)
3/3 t.test.ok...OK
2 passed; 0 skipped; 1 failed.
";
        let diags = parse_test_failures(stderr, "/proj/t.zig", "", TC_ROOT);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "teste 't.test.real' falhou: TestExpectedEqual");
        assert_eq!(diags[0].line, 10);
        assert_eq!(
            diags[0].detail.as_deref(),
            Some("expected 1, found 2\n99/99 outro...FAIL (Falso4)")
        );
    }

    #[test]
    fn projeto_texto_colado_no_frame_da_toolchain_vira_detail_e_localiza_usuario() {
        let tc = "/home/eli/ia/anvil-zig/toolchain";
        let stderr = "\
error: 'main.test.sem quebra' failed:
       a...b/home/eli/ia/anvil-zig/toolchain/zig-0.17.1/lib/std/testing.zig:584:14: 0x12514d9 in expect (std.zig)
           if (!ok) return error.TestUnexpectedResult;
                    ^
       /proj/src/main.zig:7:5: 0x1251500 in test.sem quebra (main.zig)
           try std.testing.expect(false);
           ^
failed command: /tmp/test
";
        let diags = parse_build_test_failures(stderr, "/proj/build.zig", tc);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/src/main.zig");
        assert_eq!(diags[0].line, 7);
        assert_eq!(diags[0].column, 5);
        assert_eq!(diags[0].detail.as_deref(), Some("a...b"));
    }

    #[test]
    fn projeto_texto_colado_no_frame_do_projeto_vira_detail_e_mantem_frame() {
        let stderr = "\
error: 'main.test.erro direto' failed:
       linha anterior
       a...b/proj/src/main.zig:9:12: 0x1251555 in test.erro direto (main.zig)
           return error.Explodiu;
                  ^
failed command: /tmp/test
";
        let diags = parse_build_test_failures(stderr, "/proj/build.zig", TC_ROOT);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/src/main.zig");
        assert_eq!(diags[0].line, 9);
        assert_eq!(diags[0].column, 12);
        assert_eq!(diags[0].detail.as_deref(), Some("linha anterior\na...b"));
    }
}

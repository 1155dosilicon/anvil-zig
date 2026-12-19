//! Extração de diagnósticos (arquivo, linha, coluna, mensagem) da saída do Zig.
//!
//! Dois formatos são tratados:
//! - erros de compilação: `arquivo:linha:coluna: error: mensagem`;
//! - falhas de teste em runtime: linha `N/M nome...FAIL (Erro)` seguida de
//!   frames de stack no formato `arquivo:linha:coluna: 0x... in símbolo`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

/// Divide um cabeçalho `arquivo:linha:coluna` da direita para a esquerda,
/// para tolerar `:` no caminho do arquivo.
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

/// Erros de compilação localizados (`: error: `). Notas e erros sem
/// localização (ex.: "error: the following command failed") são ignorados.
pub fn parse_compile_errors(stderr: &str) -> Vec<Diagnostic> {
    const MARK: &str = ": error: ";
    let mut out = Vec::new();
    for line in stderr.lines() {
        if let Some(idx) = line.find(MARK) {
            if let Some((file, line_no, column)) = split_location(&line[..idx]) {
                out.push(Diagnostic {
                    file,
                    line: line_no,
                    column,
                    message: line[idx + MARK.len()..].to_string(),
                });
            }
        }
    }
    out
}

/// Linha de falha de teste: `1/1 nome...FAIL (Erro)`.
fn parse_fail(line: &str) -> Option<(String, String)> {
    let idx = line.find("...FAIL")?;
    let head = &line[..idx];
    let name = head.split_once(' ').map(|(_, n)| n).unwrap_or(head);
    let rest = &line[idx..];
    let open = rest.find('(')?;
    let close = rest.find(')')?;
    if close <= open + 1 {
        return None;
    }
    Some((name.to_string(), rest[open + 1..close].to_string()))
}

struct Frame {
    file: String,
    line: u32,
    column: u32,
}

/// Frame de stack: `arquivo:linha:coluna: 0x... in símbolo (módulo)`.
/// A linha pode vir indentada (zig build test); o trim remove os espaços.
fn parse_frame(line: &str) -> Option<Frame> {
    let line = line.trim();
    let idx = line.find(": 0x")?;
    if !line[idx..].contains(" in ") {
        return None;
    }
    let (file, line, column) = split_location(&line[..idx])?;
    Some(Frame { file, line, column })
}

/// Linha de progresso de teste: `N/M nome...OK` / `N/M nome...FAIL`.
fn is_progress(line: &str) -> bool {
    match line.split_once('/') {
        Some((n, rest)) => !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && rest.contains(' '),
        None => false,
    }
}

fn finish_failure(
    name: String,
    error: String,
    frames: Vec<Frame>,
    source_file: &str,
    toolchain_root: &str,
) -> Diagnostic {
    // Prefere o primeiro frame fora da toolchain (código do usuário);
    // se não houver, usa o primeiro frame; sem frames, o arquivo de origem.
    let frame = frames
        .iter()
        .find(|f| !f.file.starts_with(toolchain_root))
        .or_else(|| frames.first());
    let (file, line, column) = match frame {
        Some(f) => (f.file.clone(), f.line, f.column),
        None => (source_file.to_string(), 1, 1),
    };
    Diagnostic {
        file,
        line,
        column,
        message: format!("teste '{name}' falhou: {error}"),
    }
}

/// Falhas de teste em runtime. `toolchain_root` é o prefixo dos caminhos da
/// toolchain, usado para ignorar frames da biblioteca padrão.
pub fn parse_test_failures(stderr: &str, source_file: &str, toolchain_root: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut current: Option<(String, String, Vec<Frame>)> = None;
    for line in stderr.lines() {
        if let Some((name, error)) = parse_fail(line) {
            if let Some((n, e, fs)) = current.take() {
                out.push(finish_failure(n, e, fs, source_file, toolchain_root));
            }
            current = Some((name, error, Vec::new()));
        } else if is_progress(line) || line.contains(" passed;") {
            if let Some((n, e, fs)) = current.take() {
                out.push(finish_failure(n, e, fs, source_file, toolchain_root));
            }
        } else if let Some(frame) = parse_frame(line) {
            if let Some((_, _, fs)) = &mut current {
                fs.push(frame);
            }
        }
    }
    if let Some((n, e, fs)) = current.take() {
        out.push(finish_failure(n, e, fs, source_file, toolchain_root));
    }
    out
}

/// Nome de teste no cabeçalho do `zig build test`: `error: 'nome' failed:`.
fn build_fail_name(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("error: ")?.strip_prefix('\'')?;
    let end = rest.find('\'')?;
    if rest[end..].contains("failed:") {
        Some(rest[..end].to_string())
    } else {
        None
    }
}

/// Fecha uma falha do `zig build test` escolhendo o primeiro frame fora da
/// toolchain (código do usuário); sem frames, não há diagnóstico localizável.
fn finish_build_failure(name: String, frames: Vec<Frame>, toolchain_root: &str) -> Option<Diagnostic> {
    let frame = frames
        .iter()
        .find(|f| !f.file.starts_with(toolchain_root))
        .or_else(|| frames.first())?;
    Some(Diagnostic {
        file: frame.file.clone(),
        line: frame.line,
        column: frame.column,
        message: format!("teste '{name}' falhou"),
    })
}

/// Falhas de teste do `zig build test`: o cabeçalho é `error: 'nome' failed:`
/// (sem localização) e a posição vem nos frames de stack que o seguem.
/// `toolchain_root` ignora os frames da biblioteca padrão.
pub fn parse_build_test_failures(stderr: &str, toolchain_root: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut current: Option<(String, Vec<Frame>)> = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(name) = build_fail_name(trimmed) {
            if let Some((n, fs)) = current.take() {
                out.extend(finish_build_failure(n, fs, toolchain_root));
            }
            current = Some((name, Vec::new()));
        } else if let Some(frame) = parse_frame(line) {
            if let Some((_, fs)) = &mut current {
                fs.push(frame);
            }
        } else if trimmed.starts_with("failed command:")
            || trimmed.starts_with("Build Summary:")
            || trimmed.starts_with("error:")
        {
            if let Some((n, fs)) = current.take() {
                out.extend(finish_build_failure(n, fs, toolchain_root));
            }
        }
    }
    if let Some((n, fs)) = current.take() {
        out.extend(finish_build_failure(n, fs, toolchain_root));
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
        let diags = parse_compile_errors(COMPILE_STDERR);
        assert_eq!(diags.len(), 1);
        assert_eq!(
            diags[0],
            Diagnostic {
                file: "bad.zig".into(),
                line: 2,
                column: 19,
                message: "type 'u8' cannot represent integer value '300'".into(),
            }
        );
    }

    #[test]
    fn parse_compile_errors_ignores_notes_and_unlocated_errors() {
        let stderr = "\
good.zig:1:1: note: struct declared here
error: the following command failed with exit code 1:
";
        assert!(parse_compile_errors(stderr).is_empty());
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
        let diags = parse_test_failures(TEST_STDERR, "/proj/badtest.zig", "/tc/zig-0.17.1");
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
        let diags = parse_test_failures(stderr, "/proj/t.zig", "/tc");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/t.zig");
        assert_eq!(diags[0].line, 1);
    }

    #[test]
    fn parse_test_failures_ignores_passing_output() {
        let stderr = "1/1 good.test.ok...OK\nAll 1 tests passed.\n";
        assert!(parse_test_failures(stderr, "/proj/good.zig", "/tc").is_empty());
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
        let diags = parse_build_test_failures(BUILD_TEST_STDERR, "/tc/zig-0.17.1");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file, "/proj/src/main.zig");
        assert_eq!(diags[0].line, 4);
        assert_eq!(diags[0].column, 5);
        assert!(diags[0].message.contains("falha de proposito"), "{}", diags[0].message);
    }

    #[test]
    fn parse_build_test_failures_ignores_passing_build() {
        let stderr = "Build Summary: 3/3 steps succeeded; 1/1 tests passed\n";
        assert!(parse_build_test_failures(stderr, "/tc").is_empty());
    }

    #[test]
    fn diagnostic_serializes_with_english_field_names() {
        let d = Diagnostic { file: "a.zig".into(), line: 2, column: 3, message: "erro".into() };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, r#"{"file":"a.zig","line":2,"column":3,"message":"erro"}"#);
    }
}

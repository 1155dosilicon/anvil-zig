// anvil-zig: modulo-verificado
//! Fichas "antes -> agora" das APIs que mudaram no Zig 0.17.1, tiradas das
//! notas de versão oficiais (0.15.1, 0.16.0, 0.17.0) e conferidas na lib/std.
//!
//! Cada ficha traz um trecho antigo (que não compila mais), o trecho novo
//! equivalente (que compila), uma explicação curta e a origem da mudança
//! (`source`). Os dois lados de cada ficha são verificados contra o Zig
//! instalado pelo teste `dois_lados_de_cada_ficha_com_o_zig_instalado`, em
//! paralelo com no máximo 4 compilações ao mesmo tempo. Fichas reprovadas
//! ficam fora e são listadas em FICHAS-PENDENTES.md.
//!
//! Os `triggers` casam mensagens de erro do compilador com a ficha
//! correspondente (usado por `zig_build`/`zig_test` e `zig_search`).
//! Fichas de projeto (`Kind::Build`) trazem o build.zig em before/after e
//! os demais arquivos (build.zig.zon, main.zig) em extra_before/extra_after.

use std::path::Path;
use std::process::{Command, ExitCode};

use serde::Serialize;

use crate::toolchain::Toolchain;

/// Como a ficha é verificada: arquivo único (`zig build-exe`) ou projeto
/// completo (`zig build`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Exe,
    Build,
}

/// Padrão simbólico da Camada 2 do `scan` (comparado token a token, nunca
/// por subcadeia de texto). Não aparece no JSON público.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    /// Sequência exata de tokens (ex.: `&["@cImport"]`, `&["errdefer", "|"]`).
    Seq(&'static [&'static str]),
    /// `**` entre valores (não ponteiro `**T`).
    ArrayMult,
    /// `void{}` como expressão (não retorno `fn ...() void {}`).
    VoidLiteral,
    /// Palavra-chave removida (`async`, `await`, `usingnamespace`).
    Keyword(&'static str),
    /// `@typeInfo(...).Tag` com tag maiúscula antiga de `std.lang.Type`.
    TypeInfoOldTag,
    /// Chamada de builtin com a quantidade antiga de argumentos.
    BuiltinArgs(&'static str, usize),
    /// `asm` com clobber em texto: `::: "memory"`.
    AsmClobberText,
    /// `for (itens) |x, i|`: um só operando e mais de uma captura.
    ForIndex,
    /// Chamada `.nome()` sem argumentos (ignorada se o arquivo define `fn nome`).
    EmptyMethod(&'static str),
    /// Só em arquivo com `fn build(X: *std.Build`: acesso `X.<campo>`.
    BuildParamField(&'static str),
    /// Só em arquivo com `fn build(X: *std.Build`: chamada `.nome(` (ignorada se o arquivo define `fn nome`).
    BuildMethod(&'static str),
    /// Só em build.zig: `exe.nome(`, com `exe` criado por `b.addExecutable` e afins.
    CompileMethod(&'static str),
    /// Só em build.zig: `.nome =` direto nas opções de `b.addExecutable` e afins.
    CompileOption(&'static str),
    /// Só em build.zig: `.{ .path = "..." }`.
    LazyPathLiteral,
    /// Só em arquivo com `fn build(X: *std.Build`: acesso `.<campo>`.
    BuildField(&'static str),
}

/// Uma ficha de migração: o que falha, o que funciona, por quê e de onde.
#[derive(Debug, Clone, Serialize)]
pub struct Card {
    pub id: &'static str,
    /// Trecho antigo: precisa falhar ao compilar no Zig 0.17.1.
    pub before: &'static str,
    /// Trecho novo: precisa compilar no Zig 0.17.1.
    pub after: &'static str,
    /// Explicação curta da mudança.
    pub explanation: &'static str,
    /// Origem da mudança: versão das notas oficiais e/ou arquivo da lib/std.
    pub source: &'static str,
    /// Subcadeias de mensagens de erro do Zig que identificam esta ficha.
    /// Não aparecem no JSON público.
    #[serde(skip)]
    pub triggers: &'static [&'static str],
    /// Padrões simbólicos para a varredura estática (Camada 2).
    /// Não aparecem no JSON público.
    #[serde(skip)]
    pub patterns: &'static [Pattern],
    /// Forma de verificação (não aparece no JSON público).
    #[serde(skip)]
    pub kind: Kind,
    /// Arquivos extras do projeto "antes" (ex.: build.zig.zon, main.zig).
    #[serde(skip)]
    pub extra_before: &'static [(&'static str, &'static str)],
    /// Arquivos extras do projeto "agora".
    #[serde(skip)]
    pub extra_after: &'static [(&'static str, &'static str)],
}

/// Base para as fichas de arquivo único: só os campos próprios variam.
const BASE: Card = Card {
    id: "",
    before: "",
    after: "",
    explanation: "",
    source: "",
    triggers: &[],
    patterns: &[],
    kind: Kind::Exe,
    extra_before: &[],
    extra_after: &[],
};

/// Fichas das APIs migradas no Zig 0.17.1 (90 no total).
pub const CARDS: &[Card] = &[
    Card {
        id: "fs-cwd",
        before: r#"const std = @import("std");
pub fn main() !void {
    const file = try std.fs.cwd().createFile("anvil-card.txt", .{});
    defer file.close();
    _ = try file.write("oi");
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const file = try std.Io.Dir.cwd().createFile(io, "anvil-card.txt", .{});
    defer file.close(io);
    try file.writeStreamingAll(io, "oi");
}
"#,
        explanation: "std.fs.cwd() saiu de cena: o diretório atual agora é std.Io.Dir.cwd(), \
e as operações de arquivo recebem um std.Io (init.io no main) como primeiro argumento; \
close e escrita também recebem io.",
        source: "notas oficiais 0.16.0 (fs migrado para Io); lib/std/Io/Dir.zig",
        triggers: &["struct 'fs' has no member named 'cwd'"],
        ..BASE
    },
    Card {
        id: "process-args",
        before: r#"const std = @import("std");
pub fn main() !void {
    const args = try std.process.argsAlloc(std.heap.page_allocator);
    defer std.process.argsFree(std.heap.page_allocator, args);
    std.debug.print("{d} args\n", .{args.len});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var it = std.process.Args.Iterator.init(init.minimal.args);
    while (it.next()) |arg| {
        _ = arg;
    }
}
"#,
        explanation: "std.process.argsAlloc/argsFree não existem mais: o main recebe \
std.process.Init e os argumentos vêm de init.minimal.args, percorridos com \
std.process.Args.Iterator (sem alocação manual no Linux).",
        source: "notas oficiais 0.16.0 (Juicy Main); lib/std/process.zig",
        triggers: &[
            "has no member named 'argsAlloc'",
            "has no member named 'argsFree'",
            "struct 'process' has no member named 'args'",
        ],
        ..BASE
    },
    Card {
        id: "heap-gpa",
        before: r#"const std = @import("std");
pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    defer _ = gpa.deinit();
    const alloc = gpa.allocator();
    const buf = try alloc.alloc(u8, 8);
    alloc.free(buf);
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var sa: std.heap.SafeAllocator = .init(std.heap.page_allocator, .{});
    defer _ = sa.deinit();
    const gpa = sa.allocator();
    const buf = try gpa.alloc(u8, 8);
    gpa.free(buf);
}
"#,
        explanation: "std.heap.GeneralPurposeAllocator foi removido (e DebugAllocator está descontinuado): \
use std.heap.SafeAllocator.init(backing, .{}), cujo deinit() devolve o número de vazamentos. \
Em main(init: std.process.Init), já há um alocador pronto em init.gpa.",
        source: "notas oficiais 0.17.0 (SafeAllocator Introduced); lib/std/heap.zig (SafeAllocator)",
        triggers: &["has no member named 'GeneralPurposeAllocator'"],
        ..BASE
    },
    Card {
        id: "thread-sleep",
        before: r#"const std = @import("std");
pub fn main() !void {
    std.Thread.sleep(1_000_000);
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    try std.Io.sleep(init.io, .fromMilliseconds(1), .awake);
}
"#,
        explanation: "std.Thread.sleep foi removido: dormir agora é uma operação de \
Io — std.Io.sleep(io, duração, relógio), com duração em std.Io.Duration \
(.fromMilliseconds) e relógio .awake (monotônico) ou .real.",
        source: "notas oficiais 0.16.0 (I/O as an Interface); lib/std/Io.zig",
        triggers: &[
            "struct 'posix' has no member named 'nanosleep'",
            "struct 'Thread' has no member named 'sleep'",
            "struct 'time' has no member named 'sleep'",
        ],
        ..BASE
    },
    Card {
        id: "child-run",
        before: r#"const std = @import("std");
pub fn main() !void {
    const result = try std.process.Child.run(.{
        .allocator = std.heap.page_allocator,
        .argv = &.{ "echo", "oi" },
    });
    _ = result;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const result = try std.process.run(init.gpa, init.io, .{
        .argv = &.{ "echo", "oi" },
    });
    init.gpa.free(result.stdout);
    init.gpa.free(result.stderr);
}
"#,
        explanation: "std.process.Child.run virou std.process.run(gpa, io, opções): \
o alocador sai das opções e vira o primeiro argumento, io é o segundo, e o \
resultado (term/stdout/stderr) pertence ao chamador, que deve liberá-lo.",
        source: "notas oficiais 0.16.0; lib/std/process.zig",
        triggers: &[
            "struct 'process.Child' has no member named 'run'",
            "struct 'Child' has no member named 'run'",
        ],
        ..BASE
    },    Card {
        id: "array-hash-map",
        before: r#"const std = @import("std");
pub fn main() !void {
    var m = std.StringArrayHashMap(u32).init(std.heap.page_allocator);
    defer m.deinit();
    try m.put("a", 1);
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var m: std.array_hash_map.String(u32) = .empty;
    defer m.deinit(init.gpa);
    try m.put(init.gpa, "a", 1);
}
"#,
        explanation: "std.StringArrayHashMap/AutoArrayHashMap foram removidos: use std.array_hash_map.Auto/String/Custom na forma unmanaged — inicialize com .empty e passe o alocador em put/deinit.",
        source: "notas oficiais 0.16.0; lib/std/array_hash_map.zig",
        triggers: &["has no member named 'StringArrayHashMap'", "has no member named 'AutoArrayHashMap'"],
        ..BASE
    },
    Card {
        id: "array-mult",
        before: r#"pub fn main() void {
    const a = [_]u8{1} ** 3;
    _ = a;
}
"#,
        after: r#"pub fn main() void {
    const a = [_]u8{ 1, 1, 1 };
    _ = a;
}
"#,
        explanation: "A sintaxe de multiplicação de arrays (a ** b) foi removida em favor de @splat; para repetir um elemento, use @splat ou liste os elementos explicitamente.",
        source: "notas oficiais 0.17.0 (Array Multiplication Syntax Removed)",
        triggers: &["binary operator '*' has whitespace on one side, but not the other"],
        patterns: &[Pattern::ArrayMult],
        ..BASE
    },
    Card {
        id: "arraylist",
        before: r#"const std = @import("std");
pub fn main() !void {
    var list = std.ArrayList(u8).init(std.heap.page_allocator);
    defer list.deinit();
    try list.append('a');
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var list: std.ArrayList(u8) = .empty;
    defer list.deinit(init.gpa);
    try list.append(init.gpa, 'a');
}
"#,
        explanation: "std.ArrayList agora é unmanaged: inicialize com .empty e passe o alocador em cada operação (append, deinit, toOwnedSlice); ArrayListUnmanaged virou alias deprecated.",
        source: "notas oficiais 0.15.1 (contêineres unmanaged); lib/std/array_list.zig",
        triggers: &["array_list.Aligned"],
        ..BASE
    },
    Card {
        id: "arraylist-bounded",
        before: r#"const std = @import("std");
pub fn main() !void {
    var stack = std.BoundedArray(i32, 8){};
    try stack.append(1);
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var buf: [8]i32 = undefined;
    var stack: std.ArrayList(i32) = .initBuffer(&buf);
    try stack.appendBounded(1);
}
"#,
        explanation: "std.BoundedArray foi removido: para um limite fixo use std.ArrayList(T).initBuffer(&buf) com appendBounded, ou receba um buffer do chamador.",
        source: "notas oficiais 0.15.1 (Removal of BoundedArray)",
        triggers: &["has no member named 'BoundedArray'"],
        ..BASE
    },
    Card {
        id: "ascii-find",
        before: r#"const std = @import("std");
pub fn main() void {
    const i = std.ascii.indexOfIgnoreCase("AbC", "b");
    std.debug.print("{?d}\n", .{i});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const i = std.ascii.findIgnoreCase("AbC", "b");
    std.debug.print("{?d}\n", .{i});
}
"#,
        explanation: "std.ascii.indexOfIgnoreCase* virou findIgnoreCase*, alinhando com std.mem.find*.",
        source: "notas oficiais 0.17.0",
        triggers: &["has no member named 'indexOfIgnoreCase'"],
        ..BASE
    },
    Card {
        id: "buffered-reader",
        before: r#"const std = @import("std");
pub fn main() !void {
    const file = try std.fs.cwd().openFile("anvil-card.txt", .{});
    defer file.close();
    var br = std.io.bufferedReader(file.reader());
    const line = try br.reader().readUntilDelimiterOrEofAlloc(std.heap.page_allocator, '\n', 4096);
    _ = line;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const file = try std.Io.Dir.cwd().openFile(io, "anvil-card.txt", .{});
    defer file.close(io);
    var buf: [4096]u8 = undefined;
    var fr = file.reader(io, &buf);
    const line = try fr.interface.takeDelimiterExclusive('\n');
    _ = line;
}
"#,
        explanation: "std.io.bufferedReader foi removido (Writergate): o buffer agora vive na interface — file.reader(io, &buf) devolve um File.Reader cujo .interface é um Io.Reader.",
        source: "notas oficiais 0.15.1 (Writergate) e 0.16.0 (I/O as an Interface)",
        triggers: &["has no member named 'bufferedReader'", "struct 'fs' has no member named 'cwd'"],
        ..BASE
    },
    Card {
        id: "child-spawn",
        before: r#"const std = @import("std");
pub fn main() !void {
    var child = std.process.Child.init(&.{"true"}, std.heap.page_allocator);
    try child.spawn();
    _ = try child.wait();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var child = try std.process.spawn(init.io, .{ .argv = &.{"true"} });
    _ = try child.wait(init.io);
}
"#,
        explanation: "std.process.Child.init/spawn/wait sem io saíram: use std.process.spawn(io, .{ .argv = ... }) e child.wait(io)/kill(io).",
        source: "notas oficiais 0.16.0; lib/std/process.zig",
        triggers: &[
            "named 'spawnAndWait' in 'process.Child'",
            "struct 'process.Child' has no member named 'init'",
            "has no member named 'ChildProcess'",
        ],
        ..BASE
    },
    Card {
        id: "fixed-buffer-stream",
        before: r#"const std = @import("std");
pub fn main() !void {
    var fbs = std.io.fixedBufferStream("oi");
    const r = fbs.reader();
    var buf: [2]u8 = undefined;
    _ = try r.readAll(&buf);
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var r: std.Io.Reader = .fixed("oi");
    var buf: [2]u8 = undefined;
    try r.readSliceAll(&buf);
}
"#,
        explanation: "std.io.fixedBufferStream foi removido: use std.Io.Reader.fixed(bytes)/std.Io.Writer.fixed(buf), interfaces prontas sobre um buffer fixo.",
        source: "notas oficiais 0.15.1 (Writergate); lib/std/Io/Reader.zig",
        triggers: &["has no member named 'fixedBufferStream'", "struct 'std' has no member named 'io'"],
        ..BASE
    },
    Card {
        id: "fs-file-read",
        before: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const file = try std.Io.Dir.cwd().openFile(io, "anvil-card.txt", .{});
    defer file.close(io);
    var buf: [16]u8 = undefined;
    const n = try file.read(&buf);
    _ = n;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const file = try std.Io.Dir.cwd().openFile(io, "anvil-card.txt", .{});
    defer file.close(io);
    var buf: [16]u8 = undefined;
    const n = try file.readStreaming(io, &.{&buf});
    _ = n;
}
"#,
        explanation: "Io.File não tem mais read/readAll/pread/readToEndAlloc. Um trecho: readStreaming(io, &.{&buf}) ou readPositionalAll(io, &buf, posição). Arquivo inteiro: var r = file.reader(io, &buf); r.interface.allocRemaining(gpa, .limited(n)). Também: seekTo -> r.seekTo(n) no reader, getEndPos -> file.length(io), setEndPos -> file.setLength(io, n).",
        source: "notas oficiais 0.16.0; lib/std/Io/File.zig",
        triggers: &[
            "named 'read' in 'Io.File'",
            "named 'readAll' in 'Io.File'",
            "named 'readToEndAlloc' in 'Io.File'",
            "named 'readToEndAllocOptions' in 'Io.File'",
            "named 'pread' in 'Io.File'",
            "named 'preadAll' in 'Io.File'",
            "named 'seekTo' in 'Io.File'",
            "named 'seekBy' in 'Io.File'",
            "named 'seekFromEnd' in 'Io.File'",
            "named 'getPos' in 'Io.File'",
            "named 'getEndPos' in 'Io.File'",
            "named 'setEndPos' in 'Io.File'",
        ],
        ..BASE
    },
    Card {
        id: "fs-file-write",
        before: r#"const std = @import("std");
pub fn main() !void {
    const file = try std.fs.cwd().createFile("anvil-card.txt", .{});
    var bw = std.io.bufferedWriter(file.writer());
    try bw.writer().print("oi {d}\n", .{7});
    try bw.flush();
    file.close();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const file = try std.Io.Dir.cwd().createFile(io, "anvil-card.txt", .{});
    defer file.close(io);
    var buf: [4096]u8 = undefined;
    var fw = file.writer(io, &buf);
    const w = &fw.interface;
    try w.print("oi {d}\n", .{7});
    try w.flush();
}
"#,
        explanation: "Escrita com buffer: std.io.bufferedWriter saiu; file.writer(io, &buf) devolve um File.Writer com buffer próprio — imprima pelo .interface (print/flush). Sem buffer: file.writeAll(x) virou file.writeStreamingAll(io, x), e pwriteAll virou writePositionalAll(io, x, posição).",
        source: "notas oficiais 0.15.1 (Writergate) e 0.16.0 (I/O as an Interface)",
        triggers: &[
            "has no member named 'bufferedWriter'",
            "struct 'fs' has no member named 'cwd'",
            "in 'Io.File.Writer'",
            "named 'write' in 'Io.File'",
            "named 'writeAll' in 'Io.File'",
            "named 'pwrite' in 'Io.File'",
            "named 'pwriteAll' in 'Io.File'",
        ],
        ..BASE
    },
    Card {
        id: "fs-makepath",
        before: r#"const std = @import("std");
pub fn main() !void {
    try std.fs.cwd().makePath("anvil-a/b");
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    try std.Io.Dir.cwd().createDirPath(init.io, "anvil-a/b");
}
"#,
        explanation: "std.fs.cwd().makePath virou std.Io.Dir.cwd().createDirPath(io, caminho).",
        source: "notas oficiais 0.16.0; lib/std/Io/Dir.zig",
        triggers: &["struct 'fs' has no member named 'cwd'"],
        ..BASE
    },
    Card {
        id: "fs-read-file-alloc",
        before: r#"const std = @import("std");
pub fn main() !void {
    const data = try std.fs.cwd().readFileAlloc(std.heap.page_allocator, "anvil-card.txt", 1024);
    defer std.heap.page_allocator.free(data);
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const data = try std.Io.Dir.cwd().readFileAlloc(init.io, "anvil-card.txt", init.gpa, .limited(1024));
    defer init.gpa.free(data);
}
"#,
        explanation: "readFileAlloc mudou de assinatura: Dir.readFileAlloc(dir, io, caminho, gpa, limite), com limite em Io.Limit (.limited(n)).",
        source: "notas oficiais 0.16.0; lib/std/Io/Dir.zig",
        triggers: &["struct 'fs' has no member named 'cwd'"],
        ..BASE
    },
    Card {
        id: "heap-page-size",
        before: r#"const std = @import("std");
pub fn main() void {
    const p: usize = std.mem.page_size;
    std.debug.print("{d}\n", .{p});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const runtime_page: usize = std.heap.pageSize();
    const min_page: usize = comptime std.heap.page_size_min;
    std.debug.print("{d} {d}\n", .{ runtime_page, min_page });
}
"#,
        explanation: "std.mem.page_size foi removido: use std.heap.pageSize() em tempo de execução e std.heap.page_size_min em tempo de compilação.",
        source: "lib/std/heap.zig (pageSize, page_size_min)",
        triggers: &["struct 'mem' has no member named 'page_size'"],
        ..BASE
    },
    Card {
        id: "heap-stack-fallback",
        before: r#"const std = @import("std");
pub fn main() void {
    var sf = std.heap.stackFallback(64, std.heap.page_allocator);
    const a = sf.get();
    _ = a;
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var buf: [64]u8 align(16) = undefined;
    var bfa: std.heap.BufferFirstAllocator = .init(&buf, std.heap.page_allocator);
    const a = bfa.allocator();
    _ = a;
}
"#,
        explanation: "std.heap.stackFallback foi removido: use std.heap.BufferFirstAllocator.init(&buf, fallback), que esgota o buffer fixo antes de cair no alocador de reserva.",
        source: "notas oficiais 0.17.0; lib/std/heap.zig",
        triggers: &["has no member named 'stackFallback'"],
        ..BASE
    },
    Card {
        id: "heap-threadsafe",
        before: r#"const std = @import("std");
pub fn main() void {
    var ts: std.heap.ThreadSafeAllocator = .{ .child_allocator = std.heap.page_allocator };
    const a = ts.allocator();
    _ = a;
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
    defer arena.deinit();
    const a = arena.allocator();
    _ = a;
}
"#,
        explanation: "std.heap.ThreadSafeAllocator foi removido (anti-pattern): os alocadores modernos já são thread-safe sem mutex — use-os diretamente, como ArenaAllocator ou page_allocator.",
        source: "notas oficiais 0.16.0 (heap.ThreadSafe Allocator Removed)",
        triggers: &["has no member named 'ThreadSafeAllocator'"],
        ..BASE
    },
    Card {
        id: "http-client",
        before: r#"const std = @import("std");
pub fn main() !void {
    var client: std.http.Client = .{ .allocator = std.heap.page_allocator };
    client.deinit();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var client: std.http.Client = .{ .allocator = init.gpa, .io = init.io };
    client.deinit();
}
"#,
        explanation: "std.http.Client agora exige o campo .io além de .allocator: var client: std.http.Client = .{ .allocator = gpa, .io = io }.",
        source: "notas oficiais 0.16.0; lib/std/http/Client.zig",
        triggers: &["missing struct field: io"],
        ..BASE
    },
    Card {
        id: "json-stringify",
        before: r#"const std = @import("std");
pub fn main() !void {
    const s = try std.json.stringifyAlloc(std.heap.page_allocator, .{ .x = 1 }, .{});
    defer std.heap.page_allocator.free(s);
    std.debug.print("{s}\n", .{s});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const s = try std.json.Stringify.valueAlloc(init.gpa, .{ .x = 1 }, .{});
    defer init.gpa.free(s);
    std.debug.print("{s}\n", .{s});
}
"#,
        explanation: "std.json.stringifyAlloc foi removido (Writergate): use std.json.Stringify.valueAlloc(gpa, valor, opções) ou std.json.fmt com {f} para imprimir.",
        source: "notas oficiais 0.15.1 (Writergate); lib/std/json/Stringify.zig",
        triggers: &[
            "has no member named 'stringifyAlloc'",
            "struct 'json' has no member named 'stringify'",
        ],
        ..BASE
    },
    Card {
        id: "net-connect",
        before: r#"const std = @import("std");
pub fn main() !void {
    const stream = try std.net.tcpConnectToHost(std.heap.page_allocator, "127.0.0.1", 8080);
    stream.close();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const addr = try std.Io.net.IpAddress.parseLiteral("127.0.0.1:8080");
    const stream = try addr.connect(init.io, .{ .mode = .stream });
    stream.close(init.io);
}
"#,
        explanation: "std.net saiu: TCP agora é std.Io.net — IpAddress.parseLiteral(\"host:porta\") e addr.connect(io, .{ .mode = .stream }); close também recebe io.",
        source: "notas oficiais 0.16.0 (I/O as an Interface); lib/std/Io/net.zig",
        triggers: &["struct 'std' has no member named 'net'", "has no member named 'tcpConnectToHost'"],
        ..BASE
    },
    Card {
        id: "net-listen",
        before: r#"const std = @import("std");
pub fn main() !void {
    const addr = try std.net.Address.parseIp("127.0.0.1", 8080);
    var server = try addr.listen(.{});
    server.deinit();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const addr = try std.Io.net.IpAddress.parseLiteral("127.0.0.1:8080");
    var server = try addr.listen(init.io, .{});
    server.deinit(init.io);
}
"#,
        explanation: "std.net.Address.parseIp/listen virou std.Io.net.IpAddress.parseLiteral + addr.listen(io, opções); accept/deinit/close recebem io.",
        source: "notas oficiais 0.16.0 (I/O as an Interface); lib/std/Io/net.zig",
        triggers: &["struct 'std' has no member named 'net'", "has no member named 'parseIp'"],
        ..BASE
    },
    Card {
        id: "process-cwd-path",
        before: r#"const std = @import("std");
pub fn main() !void {
    var buf: [std.fs.max_path_bytes]u8 = undefined;
    const n = try std.process.getCwd(&buf);
    _ = n;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var buf: [std.Io.Dir.max_path_bytes]u8 = undefined;
    const n = try std.process.currentPath(init.io, &buf);
    _ = n;
}
"#,
        explanation: "std.process.getCwd virou std.process.currentPath(io, buf)/currentPathAlloc(io, gpa); max_path_bytes agora é std.Io.Dir.max_path_bytes.",
        source: "notas oficiais 0.16.0; lib/std/process.zig",
        triggers: &["has no member named 'getCwd'"],
        ..BASE
    },
    Card {
        id: "process-env",
        before: r#"const std = @import("std");
pub fn main() !void {
    const home = try std.process.getEnvVarOwned(std.heap.page_allocator, "HOME");
    defer std.heap.page_allocator.free(home);
    std.debug.print("{s}\n", .{home});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const home = init.environ_map.get("HOME") orelse "?";
    std.debug.print("{s}\n", .{home});
}
"#,
        explanation: "std.process.getEnvVarOwned saiu: com o main 'juicy' (std.process.Init), o ambiente já vem em init.environ_map — use .get(\"VAR\").",
        source: "notas oficiais 0.16.0 (Juicy Main); lib/std/process.zig",
        triggers: &[
            "struct 'process' has no member named 'hasEnvVar'",
            "has no member named 'getEnvVarOwned'",
            "has no member named 'getenv'",
            "struct 'process' has no member named 'getEnvMap'",
        ],
        ..BASE
    },
    Card {
        id: "stdin-read",
        before: r#"const std = @import("std");
pub fn main() !void {
    var buf: [64]u8 = undefined;
    const n = try std.io.getStdIn().read(&buf);
    _ = n;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var buf: [64]u8 = undefined;
    const n = try std.Io.File.stdin().readStreaming(init.io, &.{&buf});
    _ = n;
}
"#,
        explanation: "std.io.getStdIn() virou std.Io.File.stdin(); leitura direta com readStreaming(io, &.{&buf}) ou stdin().reader(io, &buf).",
        source: "notas oficiais 0.15.1 (Writergate) e 0.16.0 (I/O as an Interface)",
        triggers: &["has no member named 'getStdIn'", "struct 'std' has no member named 'io'"],
        ..BASE
    },
    Card {
        id: "stdout-print",
        before: r#"const std = @import("std");
pub fn main() !void {
    const stdout = std.io.getStdOut().writer();
    try stdout.print("oi {d}\n", .{7});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var buf: [256]u8 = undefined;
    var fw = std.Io.File.stdout().writer(init.io, &buf);
    const w = &fw.interface;
    try w.print("oi {d}\n", .{7});
    try w.flush();
}
"#,
        explanation: "std.io.getStdOut().writer() saiu: use std.Io.File.stdout().writer(io, &buf) e imprima pelo .interface (print/flush); std.debug.print continua funcionando.",
        source: "notas oficiais 0.15.1 (Writergate) e 0.16.0 (I/O as an Interface)",
        triggers: &["has no member named 'getStdOut'", "struct 'std' has no member named 'io'"],
        ..BASE
    },
    Card {
        id: "thread-mutex",
        before: r#"const std = @import("std");
pub fn main() void {
    var m: std.Thread.Mutex = .{};
    m.lock();
    defer m.unlock();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var m: std.Io.Mutex = .init;
    try m.lock(init.io);
    defer m.unlock(init.io);
}
"#,
        explanation: "std.Thread.Mutex virou std.Io.Mutex: inicialize com .init e use lock(io)/unlock(io) — sincronização agora depende de Io.",
        source: "notas oficiais 0.16.0; lib/std/Io.zig",
        triggers: &["struct 'Thread' has no member named 'Mutex'"],
        ..BASE
    },
    Card {
        id: "thread-pool",
        before: r#"const std = @import("std");
fn work(_: usize) void {}
pub fn main() !void {
    var pool: std.Thread.Pool = undefined;
    try pool.init(.{ .allocator = std.heap.page_allocator });
    defer pool.deinit();
    var wg: std.Thread.WaitGroup = .{};
    pool.spawnWg(&wg, work, .{1});
    wg.wait();
}
"#,
        after: r#"const std = @import("std");
fn work(_: usize) void {}
pub fn main(init: std.process.Init) !void {
    var g: std.Io.Group = .init;
    g.async(init.io, work, .{1});
    try g.await(init.io);
}
"#,
        explanation: "std.Thread.Pool/WaitGroup foram removidos: use std.Io.Group — g.async(io, fn, args) agenda e g.await(io) espera; o Io decide o paralelismo.",
        source: "notas oficiais 0.16.0; lib/std/Io.zig",
        triggers: &["struct 'Thread' has no member named 'Pool'", "struct 'Thread' has no member named 'WaitGroup'"],
        ..BASE
    },
    Card {
        id: "time-timer",
        before: r#"const std = @import("std");
pub fn main() !void {
    var timer = try std.time.Timer.start();
    const ns = timer.read();
    _ = ns;
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const start = std.Io.Timestamp.now(init.io, .awake);
    const elapsed = start.durationTo(std.Io.Timestamp.now(init.io, .awake));
    _ = elapsed;
}
"#,
        explanation: "std.time.Timer e std.time.Instant foram removidos: meça intervalos com std.Io.Timestamp.now(io, .awake) e start.durationTo(agora).",
        source: "notas oficiais 0.16.0; lib/std/Io.zig",
        triggers: &[
            "struct 'time' has no member named 'Instant'",
            "struct 'posix' has no member named 'clock_gettime'",
            "struct 'time' has no member named 'Timer'"],
        ..BASE
    },
    Card {
        id: "time-timestamp",
        before: r#"const std = @import("std");
pub fn main() void {
    const ts = std.time.timestamp();
    std.debug.print("{d}\n", .{ts});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const ts = std.Io.Timestamp.now(init.io, .real);
    std.debug.print("{d}\n", .{ts.nanoseconds});
}
"#,
        explanation: "std.time.timestamp/milliTimestamp viraram std.Io.Timestamp.now(io, .real), com o campo .nanoseconds e os métodos toSeconds()/toMilliseconds().",
        source: "notas oficiais 0.16.0; lib/std/Io.zig",
        triggers: &[
            "struct 'time' has no member named 'timestamp'",
            "has no member named 'milliTimestamp'",
            "has no member named 'nanoTimestamp'",
        ],
        ..BASE
    },
    Card {
        id: "type-int",
        before: r#"const std = @import("std");
const T = std.meta.Int(.unsigned, 10);
pub fn main() void {
    const x: T = 5;
    std.debug.print("{d}\n", .{x});
}
"#,
        after: r#"const T = @Int(.unsigned, 10);
pub fn main() void {
    const x: T = 5;
    std.debug.print("{d}\n", .{x});
}
const std = @import("std");
"#,
        explanation: "std.meta.Int foi removido: use o builtin @Int(.unsigned/.signed, bits).",
        source: "notas oficiais 0.16.0 (@Type dividido em builtins)",
        triggers: &["struct 'meta' has no member named 'Int'"],
        ..BASE
    },
    Card {
        id: "type-reify",
        before: r#"const T = @Type(.{ .int = .{ .signedness = .unsigned, .bits = 10 } });
pub fn main() void {
    const x: T = 5;
    _ = x;
}
"#,
        after: r#"const T = @Int(.unsigned, 10);
pub fn main() void {
    const x: T = 5;
    _ = x;
}
"#,
        explanation: "@Type foi dividido em builtins específicos: @Int, @Struct, @Enum, @Union, @Pointer, @Fn, @Tuple, @EnumLiteral.",
        source: "notas oficiais 0.16.0 (@Type dividido em builtins)",
        triggers: &["invalid builtin function: '@Type'"],
        patterns: &[Pattern::Seq(&["@Type"])],
        ..BASE
    },
    Card {
        id: "type-tuple",
        before: r#"const std = @import("std");
const T = std.meta.Tuple(&.{ u32, u8 });
pub fn main() void {
    const t: T = .{ 1, 2 };
    std.debug.print("{d}\n", .{t[0]});
}
"#,
        after: r#"const T = @Tuple(&.{ u32, u8 });
pub fn main() void {
    const t: T = .{ 1, 2 };
    std.debug.print("{d}\n", .{t[0]});
}
const std = @import("std");
"#,
        explanation: "std.meta.Tuple foi removido: use o builtin @Tuple(&.{ tipos }).",
        source: "notas oficiais 0.16.0 (@Type dividido em builtins)",
        triggers: &["struct 'meta' has no member named 'Tuple'"],
        ..BASE
    },
    Card {
        id: "zon-parse",
        before: r#"const std = @import("std");
const Cfg = struct { name: []const u8, port: u16 };
pub fn main() !void {
    var diag: std.zon.parse.Diagnostics = undefined;
    defer diag.deinit(std.heap.page_allocator);
    const cfg = try std.zon.parse.fromSliceAlloc(Cfg, std.heap.page_allocator,
        ".{ .name = \"x\", .port = 80 }", &diag, .{});
    defer std.zon.parse.free(std.heap.page_allocator, cfg);
}
"#,
        after: r#"const std = @import("std");
const Cfg = struct { name: []const u8, port: u16 };
pub fn main(init: std.process.Init) !void {
    var diag: std.zon.parse.Diagnostics = undefined;
    const cfg = std.zon.parse.fromSlice(Cfg, .{
        .gpa = init.gpa,
        .arena = init.arena.allocator(),
        .source = ".{ .name = \"x\", .port = 80 }",
        .diagnostics = &diag,
    }) catch |err| switch (err) {
        error.ParseZon => diag.fatal("cfg.zon"),
        error.OutOfMemory => return error.OutOfMemory,
    };
    _ = cfg;
}
"#,
        explanation: "std.zon.parse.fromSliceAlloc saiu: use fromSlice(T, .{ .gpa, .arena, .source, .diagnostics }) e trate error.ParseZon com diag.fatal(arquivo).",
        source: "notas oficiais 0.17.0; lib/std/zon.zig",
        triggers: &["has no member named 'fromSliceAlloc'"],
        ..BASE
    },
    Card {
        id: "build-root-module",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_source_file = b.path("main.zig"),
        .target = b.graph.host,
        .optimize = .debug,
    });
    b.installArtifact(exe);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        explanation: "root_source_file foi removido de addExecutable e amigos: crie o módulo com b.createModule(.{ .root_source_file, .target, .optimize }) e passe-o em .root_module.",
        source: "notas oficiais 0.15.1 (Removed Deprecated Implicit Root Module)",
        triggers: &["no field named 'root_source_file'"],
        patterns: &[
            Pattern::CompileOption("root_source_file"),
            Pattern::CompileMethod("setTarget"),
            Pattern::CompileMethod("setBuildMode"),
        ],
        kind: Kind::Build,
        extra_before: &[("build.zig.zon", r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        extra_after: &[("build.zig.zon", r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        ..BASE
    },
    Card {
        id: "build-lazy-path",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = .{ .path = "main.zig" },
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        explanation: "LazyPath não tem mais o campo .path: um caminho relativo ao build.zig é b.path(\"...\"). Para um caminho absoluto, use b.graph.cwdRelativePath(\"/...\").",
        source: "lib/std/Build.zig (LazyPath, path)",
        triggers: &["no field named 'path' in union 'Build.LazyPath'"],
        patterns: &[Pattern::LazyPathLiteral],
        kind: Kind::Build,
        extra_before: &[("main.zig", "pub fn main() void {}\n")],
        extra_after: &[("main.zig", "pub fn main() void {}\n")],
        ..BASE
    },
    Card {
        id: "build-zon-fingerprint",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        explanation: "build.zig.zon agora exige o campo fingerprint (u64): o próprio zig build sugere o valor no erro; name+fingerprint identificam o projeto na árvore de dependências.",
        source: "notas oficiais 0.16.0",
        triggers: &["missing top-level 'fingerprint' field", "invalid fingerprint"],
        kind: Kind::Build,
        extra_before: &[("build.zig.zon", r#".{
    .name = .demo,
    .version = "0.0.0",
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        extra_after: &[("build.zig.zon", r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        ..BASE
    },
    Card {
        id: "build-zon-name",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const exe = b.addExecutable(.{
        .name = "demo",
        .root_module = b.createModule(.{
            .root_source_file = b.path("main.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    b.installArtifact(exe);
}
"#,
        explanation: "O campo name de build.zig.zon agora é um enum literal (.demo), não uma string (\"demo\").",
        source: "notas oficiais 0.16.0",
        triggers: &["expected enum literal"],
        kind: Kind::Build,
        extra_before: &[("build.zig.zon", r#".{
    .name = "demo",
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        extra_after: &[("build.zig.zon", r#".{
    .name = .demo,
    .version = "0.0.0",
    .fingerprint = 0xd642dfa0649c3741,
    .paths = .{ "build.zig", "build.zig.zon", "main.zig" },
}
"#), ("main.zig", r#"pub fn main() void {}
"#)],
        ..BASE
    },
    Card {
        id: "build-addlibrary",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    const l = b.addStaticLibrary(.{ .name = "l", .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize });
    b.installArtifact(l);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    const l = b.addLibrary(.{ .name = "l", .linkage = .static, .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(l);
}
"#,
        explanation: "b.addStaticLibrary e b.addSharedLibrary foram unificados em b.addLibrary(.{ .name, .linkage = .static/.dynamic, .root_module = b.createModule(...) }).",
        source: "lib/std/Build.zig (addLibrary)",
        triggers: &[
            "named 'addStaticLibrary'",
            "named 'addSharedLibrary'",
        ],
        patterns: &[
            Pattern::BuildMethod("addStaticLibrary"),
            Pattern::BuildMethod("addSharedLibrary"),
        ],
        kind: Kind::Build,
        extra_before: &[("main.zig", "pub fn main() void {}\n")],
        extra_after: &[("main.zig", "pub fn main() void {}\n")],
        ..BASE
    },
    Card {
        id: "async",
        before: r#"const std = @import("std");
fn dobro(x: u32) u32 {
    return x * 2;
}
pub fn main() void {
    var fr = async dobro(4);
    std.debug.print("{d}\n", .{await fr});
}
"#,
        after: r#"const std = @import("std");
fn dobro(x: u32) u32 {
    return x * 2;
}
pub fn main(init: std.process.Init) !void {
    var fut = init.io.async(dobro, .{4});
    std.debug.print("{d}\n", .{fut.await(init.io)});
}
"#,
        explanation: "As palavras-chave async e await foram removidas da linguagem: use init.io.async(fn, args) e fut.await(init.io) da interface std.Io.",
        source: "notas oficiais 0.15.1 (async and await keywords removed) e 0.16.0 (Future); lib/std/Io.zig",
        triggers: &[],
        patterns: &[Pattern::Keyword("async"), Pattern::Keyword("await")],
        ..BASE
    },
    Card {
        id: "build-args",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    const r = b.addRunArtifact(exe);
    if (b.args) |args| r.addArgs(args);
    b.step("run", "Roda").dependOn(&r.step);
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    const r = b.addRunArtifact(exe);
    r.addPassthruArgs();
    b.step("run", "Roda").dependOn(&r.step);
}
"#,
        explanation: "b.args foi removido de std.Build: para repassar argumentos ao passo de execução, chame r.addPassthruArgs() no Build.Step.Run.",
        source: "notas oficiais 0.17.0 (Run Step: Passthru Args); lib/std/Build/Step/Run.zig",
        triggers: &["no field named 'args' in struct 'Build'"],
        patterns: &[Pattern::BuildParamField("args")],
        kind: Kind::Build,
        extra_before: &[("main.zig", "pub fn main() void {}\n")],
        extra_after: &[("main.zig", "pub fn main() void {}\n")],
        ..BASE
    },
    Card {
        id: "bitset",
        before: r#"const std = @import("std");
const E = enum { a, b };
pub fn main() !void {
    var b = std.StaticBitSet(8).initEmpty();
    b.set(1);
    var s = std.EnumSet(E).initEmpty();
    s.insert(.a);
    std.debug.print("{d} {d}\n", .{ b.count(), s.count() });
}
"#,
        after: r#"const std = @import("std");
const E = enum { a, b };
pub fn main() !void {
    var b: std.bit_set.Static(8) = .empty;
    b.set(1);
    var s: std.EnumSet(E) = .empty;
    s.insert(.a);
    std.debug.print("{d} {d}\n", .{ b.count(), s.count() });
}
"#,
        explanation: "initEmpty() e initFull() foram removidos de StaticBitSet/bit_set e EnumSet (e std.StaticBitSet foi descontinuado em favor de std.bit_set.Static): inicialize com .empty e .full.",
        source: "notas oficiais 0.16.0 e 0.17.0 (Deprecations); lib/std/bit_set.zig; lib/std/enums.zig",
        triggers: &[
            "has no member named 'initEmpty'",
            "has no member named 'initFull'",
        ],
        patterns: &[
            Pattern::EmptyMethod("initEmpty"),
            Pattern::EmptyMethod("initFull"),
        ],
        ..BASE
    },
    Card {
        id: "cast",
        before: r#"const std = @import("std");
pub fn main() !void {
    const x: u64 = 5;
    const y = @intCast(u8, x);
    std.debug.print("{d}\n", .{y});
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    const x: u64 = 5;
    const y: u8 = @intCast(x);
    const z = @as(u16, @intCast(x));
    std.debug.print("{d} {d}\n", .{ y, z });
}
"#,
        explanation: "Builtins de conversão como @intCast/@floatCast/@ptrCast recebem só o valor (1 argumento): o tipo de destino vem da anotação da variável ou de @as(T, @intCast(x)).",
        source: "lib/std/zig/BuiltinFn.zig (@intCast com 1 parâmetro)",
        patterns: &[Pattern::BuiltinArgs("@intCast", 2), Pattern::BuiltinArgs("@floatCast", 2), Pattern::BuiltinArgs("@ptrCast", 2), Pattern::BuiltinArgs("@alignCast", 2), Pattern::BuiltinArgs("@bitCast", 2), Pattern::BuiltinArgs("@truncate", 2)],
        ..BASE
    },
    Card {
        id: "cimport",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    exe.root_module.link_libc = true;
    exe.root_module.addIncludePath(b.path("."));
    exe.root_module.addCSourceFile(.{ .file = b.path("a.c") });
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    const t = b.addTranslateC(.{ .root_source_file = b.path("a.h"), .target = target, .optimize = optimize });
    exe.root_module.addImport("c", t.createModule());
    exe.root_module.addCSourceFile(.{ .file = b.path("a.c") });
    exe.root_module.link_libc = true;
}
"#,
        explanation: "@cImport/@cInclude foram removidos: traduza cabeçalhos C no build.zig com b.addTranslateC(.{ .root_source_file, .target, .optimize }), exponha com exe.root_module.addImport(\"c\", t.createModule()) e importe via @import(\"c\").",
        source: "notas oficiais 0.16.0 (@cImport Moving to Build System) e 0.17.0 (C Translation Moving to External Package); lib/std/Build/Step/TranslateC.zig",
        triggers: &["invalid builtin function: '@cImport'"],
        patterns: &[Pattern::Seq(&["@cImport"])],
        kind: Kind::Build,
        extra_before: &[
            ("a.c", "int q(void) {\n    return 1;\n}\n"),
            ("a.h", "int q(void);\n"),
            ("main.zig", "const c = @cImport(@cInclude(\"a.h\"));\npub fn main() void {\n    _ = c.q();\n}\n"),
        ],
        extra_after: &[
            ("a.c", "int q(void) {\n    return 1;\n}\n"),
            ("a.h", "int q(void);\n"),
            ("main.zig", "const c = @import(\"c\");\npub fn main() void {\n    _ = c.q();\n}\n"),
        ],
        ..BASE
    },
    Card {
        id: "thread-condition",
        before: r#"const std = @import("std");
pub fn main() !void {
    var c: std.Thread.Condition = .{};
    c.signal();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var mu: std.Io.Mutex = .init;
    var c: std.Io.Condition = .init;
    try mu.lock(init.io);
    mu.unlock(init.io);
    c.signal(init.io);
}
"#,
        explanation: "std.Thread.Condition foi removido: use std.Io.Condition, inicializado com .init, passando init.io para wait/signal/broadcast junto de std.Io.Mutex.",
        source: "notas oficiais 0.16.0 (Sync Primitives); lib/std/Io.zig",
        triggers: &["struct 'Thread' has no member named 'Condition'"],
        ..BASE
    },
    Card {
        id: "build-environ",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    if (b.graph.env_map.get("HOME")) |h| std.log.info("{s}", .{h});
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    if (b.graph.environ_map.get("HOME")) |h| std.log.info("{s}", .{h});
}
"#,
        explanation: "b.graph.env_map foi renomeado para b.graph.environ_map em std.Build.Graph.",
        source: "lib/std/Build.zig (Graph.environ_map)",
        triggers: &["no field named 'env_map' in struct 'Build.Graph'"],
        patterns: &[Pattern::BuildField("env_map")],
        kind: Kind::Build,
        extra_before: &[("main.zig", "pub fn main() void {}\n")],
        extra_after: &[("main.zig", "pub fn main() void {}\n")],
        ..BASE
    },
    Card {
        id: "errdefer",
        before: r#"const std = @import("std");
fn f() !void {
    errdefer |err| std.debug.print("limpando {t}\n", .{err});
    return error.A;
}
pub fn main() void {
    f() catch {};
}
"#,
        after: r#"const std = @import("std");
fn f() !void {
    errdefer std.debug.print("limpando\n", .{});
    return error.A;
}
pub fn main() void {
    f() catch |err| std.debug.print("{t}\n", .{err});
}
"#,
        explanation: "A captura de erro em errdefer (errdefer |err|) foi removida da linguagem: use errdefer sem captura e trate o erro no catch do chamador.",
        source: "notas oficiais 0.17.0 (errdefer Capture Removed)",
        triggers: &["expected block or expression, found '|'"],
        patterns: &[Pattern::Seq(&["errdefer", "|"])],
        ..BASE
    },
    Card {
        id: "fmt-nomes",
        before: r#"const std = @import("std");
pub fn main() !void {
    const gpa = std.heap.page_allocator;
    const z = try std.fmt.allocPrintZ(gpa, "a{d}", .{1});
    defer gpa.free(z);
    var b: [8]u8 = undefined;
    const n = std.fmt.formatIntBuf(&b, 10, 10, .lower, .{});
    std.debug.print("{s} {s} {s}\n", .{ z, b[0..n], std.fmt.fmtSliceHexLower("ab") });
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const z = try init.gpa.printSentinel("a{d}", .{1}, 0);
    defer init.gpa.free(z);
    var b: [8]u8 = undefined;
    const n = std.fmt.printInt(&b, 10, 10, .lower, .{});
    std.debug.print("{s} {s} {x}\n", .{ z, b[0..n], "ab" });
}
"#,
        explanation: "std.fmt.allocPrintZ virou allocator.printSentinel(..., 0), std.fmt.format(w, fmt, args) virou w.print(fmt, args), formatIntBuf virou std.fmt.printInt, e fmtSliceHexLower/Upper foram removidos em favor dos especificadores {x}/{X}.",
        source: "notas oficiais 0.15.1, 0.16.0 e 0.17.0 (fmt.allocPrint moved to mem.Allocator); lib/std/mem/Allocator.zig; lib/std/fmt.zig",
        triggers: &[
            "struct 'fmt' has no member named 'format'",
            "has no member named 'allocPrintZ'",
            "has no member named 'formatIntBuf'",
            "has no member named 'fmtSliceHexLower'",
            "has no member named 'fmtSliceHexUpper'",
        ],
        ..BASE
    },
    Card {
        id: "fmt-tamanho-duracao",
        before: r#"const std = @import("std");
pub fn main() void {
    const bytes: u64 = 2048;
    const ns: u64 = 1_500_000_000;
    std.debug.print("{} {}\n", .{ std.fmt.fmtIntSizeBin(bytes), std.fmt.fmtDuration(ns) });
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const bytes: u64 = 2048;
    const d: std.Io.Duration = .fromNanoseconds(1_500_000_000);
    std.debug.print("{Bi} {B} {f} {f}\n", .{ bytes, bytes, d, std.ascii.hexEscape("a\x01", .lower) });
}
"#,
        explanation: "Funções de std.fmt viraram especificadores: fmtIntSizeBin -> {Bi} e fmtIntSizeDec -> {B} no próprio inteiro. fmtDuration (e o {D} da 0.15) -> std.Io.Duration com {f}. fmtSliceEscapeLower/Upper -> std.ascii.hexEscape com {f}.",
        source: "notas oficiais 0.15.1 (Deletions and Deprecations); lib/std/Io/Writer.zig; lib/std/Io.zig (Duration); lib/std/ascii.zig (hexEscape)",
        triggers: &[
            "has no member named 'fmtIntSizeBin'",
            "has no member named 'fmtIntSizeDec'",
            "has no member named 'fmtDuration'",
            "has no member named 'fmtDurationSigned'",
            "has no member named 'fmtSliceEscapeLower'",
            "has no member named 'fmtSliceEscapeUpper'",
            "invalid format string 'D' for type",
        ],
        ..BASE
    },
    Card {
        id: "format",
        before: r#"const std = @import("std");
const P = struct {
    x: u8,
    pub fn format(self: P, comptime fmt: []const u8, options: std.fmt.FormatOptions, w: anytype) !void {
        _ = fmt;
        _ = options;
        try w.print("<{d}>", .{self.x});
    }
};
pub fn main() void {
    std.debug.print("{f}\n", .{P{ .x = 1 }});
}
"#,
        after: r#"const std = @import("std");
const P = struct {
    x: u8,
    pub fn format(self: P, w: *std.Io.Writer) std.Io.Writer.Error!void {
        try w.print("<{d}>", .{self.x});
    }
};
pub fn main() void {
    std.debug.print("{f}\n", .{P{ .x = 1 }});
}
"#,
        explanation: "std.fmt.FormatOptions saiu e a assinatura de format mudou (Writergate): agora é pub fn format(self: T, w: *std.Io.Writer) std.Io.Writer.Error!void, sem fmt nem options, chamada com {f}.",
        source: "notas oficiais 0.15.1 (Format Methods No Longer Have Format Strings or Options) e 0.16.0; lib/std/fmt.zig",
        triggers: &["has no member named 'FormatOptions'"],
        ..BASE
    },
    Card {
        id: "fs-absolute",
        before: r#"const std = @import("std");
pub fn main() !void {
    const f = try std.fs.openFileAbsolute("/etc/hosts", .{});
    defer f.close();
    var b: [std.fs.max_path_bytes]u8 = undefined;
    std.debug.print("{s}\n", .{try std.fs.selfExePath(&b)});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const f = try std.Io.Dir.openFileAbsolute(init.io, "/etc/hosts", .{});
    defer f.close(init.io);
    var b: [std.Io.Dir.max_path_bytes]u8 = undefined;
    const n = try std.process.executablePath(init.io, &b);
    std.debug.print("{s}\n", .{b[0..n]});
}
"#,
        explanation: "std.fs.openFileAbsolute virou std.Io.Dir.openFileAbsolute(io, ...), std.fs.selfExePath virou std.process.executablePath(io, &buf) e max_path_bytes passou para std.Io.Dir.max_path_bytes.",
        source: "notas oficiais 0.16.0 (File System); lib/std/Io/Dir.zig; lib/std/process.zig",
        triggers: &[
            "struct 'fs' has no member named 'openFileAbsolute'",
            "has no member named 'selfExePath'",
        ],
        ..BASE
    },
    Card {
        id: "build-link",
        before: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    exe.linkLibC();
    exe.linkSystemLibrary("m");
    exe.addIncludePath(b.path("."));
    exe.addCSourceFile(.{ .file = b.path("a.c"), .flags = &.{} });
}
"#,
        after: r#"const std = @import("std");
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const exe = b.addExecutable(.{ .name = "x", .root_module = b.createModule(.{ .root_source_file = b.path("main.zig"), .target = target, .optimize = optimize }) });
    b.installArtifact(exe);
    exe.root_module.link_libc = true;
    exe.root_module.linkSystemLibrary("m", .{});
    exe.root_module.addIncludePath(b.path("."));
    exe.root_module.addCSourceFile(.{ .file = b.path("a.c"), .flags = &.{} });
}
"#,
        explanation: "linkLibC, linkSystemLibrary, addIncludePath, addCSourceFile e addObjectFile saíram de Build.Step.Compile (exe) e foram para exe.root_module (exe.root_module.link_libc = true, linkSystemLibrary(nome, .{}), etc.).",
        source: "lib/std/Build/Module.zig; lib/std/Build/Step/Compile.zig",
        triggers: &[
            "no field or member function named 'linkLibC' in 'Build.Step.Compile'",
            "no field or member function named 'linkSystemLibrary' in 'Build.Step.Compile'",
            "no field or member function named 'addIncludePath' in 'Build.Step.Compile'",
            "no field or member function named 'addCSourceFile' in 'Build.Step.Compile'",
            "no field or member function named 'addObjectFile' in 'Build.Step.Compile'",
        ],
        patterns: &[
            Pattern::BuildMethod("linkLibC"),
            Pattern::CompileMethod("linkLibCpp"),
            Pattern::CompileMethod("linkSystemLibrary"),
            Pattern::CompileMethod("linkLibrary"),
            Pattern::CompileMethod("linkFramework"),
            Pattern::CompileMethod("addIncludePath"),
            Pattern::CompileMethod("addLibraryPath"),
            Pattern::CompileMethod("addCSourceFile"),
            Pattern::CompileMethod("addCSourceFiles"),
            Pattern::CompileMethod("addObjectFile"),
        ],
        kind: Kind::Build,
        extra_before: &[
            ("a.c", "int q(void) {\n    return 1;\n}\n"),
            ("a.h", "int q(void);\n"),
            ("main.zig", "extern fn q() c_int;\npub fn main() void {\n    _ = q();\n}\n"),
        ],
        extra_after: &[
            ("a.c", "int q(void) {\n    return 1;\n}\n"),
            ("a.h", "int q(void);\n"),
            ("main.zig", "extern fn q() c_int;\npub fn main() void {\n    _ = q();\n}\n"),
        ],
        ..BASE
    },
    Card {
        id: "linkedlist",
        before: r#"const std = @import("std");
pub fn main() !void {
    var l = std.SinglyLinkedList(u8){};
    var x = std.SinglyLinkedList(u8).Node{ .data = 7 };
    l.prepend(&x);
    std.debug.print("{d}\n", .{l.popFirst().?.data});
}
"#,
        after: r#"const std = @import("std");
const Item = struct { valor: u8, node: std.SinglyLinkedList.Node = .{} };
pub fn main() !void {
    var l: std.SinglyLinkedList = .{};
    var x: Item = .{ .valor = 7 };
    l.prepend(&x.node);
    const n = l.popFirst().?;
    const it: *Item = @fieldParentPtr("node", n);
    std.debug.print("{d}\n", .{it.valor});
}
"#,
        explanation: "std.SinglyLinkedList e std.DoublyLinkedList (antes TailQueue) deixaram de ser genéricos (SinglyLinkedList(T)): agora são listas intrusivas — embuta .Node na struct e recupere o item com @fieldParentPtr.",
        source: "notas oficiais 0.15.1 (De-Genericify Linked Lists); lib/std/SinglyLinkedList.zig; lib/std/DoublyLinkedList.zig",
        patterns: &[
            Pattern::Seq(&["std", ".", "SinglyLinkedList", "("]),
            Pattern::Seq(&["std", ".", "DoublyLinkedList", "("]),
        ],
        ..BASE
    },
    Card {
        id: "mem-copy",
        before: r#"const std = @import("std");
pub fn main() !void {
    var b: [2]u8 = undefined;
    std.mem.copy(u8, &b, "ab");
    std.debug.print("{s}\n", .{&b});
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var b: [2]u8 = undefined;
    @memcpy(&b, "ab");
    std.debug.print("{s}\n", .{&b});
}
"#,
        explanation: "std.mem.copy foi removido: use o builtin @memcpy(dest, src) (ou std.mem.copyForwards/copyBackwards quando houver sobreposição).",
        source: "lib/std/mem.zig (copyForwards/copyBackwards)",
        triggers: &["struct 'mem' has no member named 'copy'"],
        ..BASE
    },
    Card {
        id: "mem-split",
        before: r#"const std = @import("std");
pub fn main() !void {
    var it = std.mem.split(u8, "a b", " ");
    var tk = std.mem.tokenize(u8, "a  b", " \t");
    std.debug.print("{s} {s}\n", .{ it.next().?, tk.next().? });
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var it = std.mem.splitScalar(u8, "a b", ' ');
    var tk = std.mem.tokenizeAny(u8, "a  b", " \t");
    std.debug.print("{s} {s}\n", .{ it.next().?, tk.next().? });
}
"#,
        explanation: "std.mem.split e std.mem.tokenize foram removidos: escolha a variante explícita splitScalar/splitSequence/splitAny ou tokenizeScalar/tokenizeSequence/tokenizeAny.",
        source: "lib/std/mem.zig (splitScalar/tokenizeAny)",
        triggers: &[
            "struct 'mem' has no member named 'split'",
            "struct 'mem' has no member named 'tokenize'",
        ],
        ..BASE
    },
    Card {
        id: "mem-trim",
        before: r#"const std = @import("std");
pub fn main() !void {
    std.debug.print("{s}{s}\n", .{ std.mem.trimLeft(u8, "  a", " "), std.mem.trimRight(u8, "b  ", " ") });
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    std.debug.print("{s}{s}\n", .{ std.mem.trimStart(u8, "  a", " "), std.mem.trimEnd(u8, "b  ", " ") });
}
"#,
        explanation: "std.mem.trimLeft e std.mem.trimRight foram renomeados para std.mem.trimStart e std.mem.trimEnd.",
        source: "lib/std/mem.zig (trimStart/trimEnd)",
        triggers: &[
            "has no member named 'trimLeft'",
            "has no member named 'trimRight'",
        ],
        ..BASE
    },
    Card {
        id: "minusculas",
        before: r#"const std = @import("std");
export fn f() callconv(.C) void {}
pub fn main() void {
    var a = std.atomic.Value(u32).init(0);
    _ = a.fetchAdd(1, .Monotonic);
}
"#,
        after: r#"const std = @import("std");
export fn f() callconv(.c) void {}
pub fn main() void {
    var a = std.atomic.Value(u32).init(0);
    _ = a.fetchAdd(1, .monotonic);
}
"#,
        explanation: "Tags de CallingConvention e AtomicOrder passaram para minúsculas: callconv(.C) virou callconv(.c), e .Monotonic/.SeqCst/.Acquire/.Release/.AcqRel viraram .monotonic/.seq_cst/.acquire/.release/.acq_rel. Também o modo (builtin.mode == .debug, .safe, .fast, .small) e a ordem de bytes (.little, .big).",
        source: "lib/std/lang.zig (CallingConvention e AtomicOrder)",
        triggers: &[
            "named 'Debug' in enum 'lang.Optimize'",
            "named 'ReleaseSafe' in enum 'lang.Optimize'",
            "named 'ReleaseFast' in enum 'lang.Optimize'",
            "named 'ReleaseSmall' in enum 'lang.Optimize'",
            "named 'Little' in enum 'lang.Endian'",
            "named 'Big' in enum 'lang.Endian'",
            "union 'lang.CallingConvention' has no member named 'C'",
            "enum 'lang.AtomicOrder' has no member named 'Monotonic'",
            "enum 'lang.AtomicOrder' has no member named 'SeqCst'",
            "enum 'lang.AtomicOrder' has no member named 'Acquire'",
            "enum 'lang.AtomicOrder' has no member named 'Release'",
            "enum 'lang.AtomicOrder' has no member named 'AcqRel'",
        ],
        patterns: &[
            Pattern::Seq(&["callconv", "(", ".", "C", ")"]),
            Pattern::Seq(&[".", "Monotonic"]),
            Pattern::Seq(&[".", "SeqCst"]),
            Pattern::Seq(&[".", "Acquire"]),
            Pattern::Seq(&[".", "Release"]),
            Pattern::Seq(&[".", "AcqRel"]),
        ],
        ..BASE
    },
    Card {
        id: "packed-union",
        before: r#"const std = @import("std");
const U = packed union { a: u8, b: u4 };
pub fn main() void {
    const u: U = .{ .a = 1 };
    std.debug.print("{d}\n", .{u.b});
}
"#,
        after: r#"const std = @import("std");
const U = packed union(u8) { a: u8, b: packed struct(u8) { v: u4, _: u4 = 0 } };
pub fn main() void {
    const u: U = .{ .a = 1 };
    std.debug.print("{d}\n", .{u.b.v});
}
"#,
        explanation: "Campos de packed union não podem mais ter tamanhos em bits diferentes: todos os campos precisam ter o mesmo @bitSizeOf (use packed union(T) e preencha os bits restantes com packed struct).",
        source: "notas oficiais 0.16.0 (Forbid Unused Bits in Packed Unions e Allow Explicit Backing Integers on Packed Unions)",
        triggers: &["field bit width does not match earlier field"],
        ..BASE
    },
    Card {
        id: "pqueue",
        before: r#"const std = @import("std");
fn lt(_: void, a: u8, b: u8) std.math.Order {
    return std.math.order(a, b);
}
pub fn main() !void {
    var q = std.PriorityQueue(u8, void, lt).init(std.heap.page_allocator, {});
    defer q.deinit();
    try q.add(2);
    std.debug.print("{d}\n", .{q.remove()});
}
"#,
        after: r#"const std = @import("std");
fn lt(_: void, a: u8, b: u8) std.math.Order {
    return std.math.order(a, b);
}
pub fn main(init: std.process.Init) !void {
    var q: std.PriorityQueue(u8, void, lt) = .empty;
    defer q.deinit(init.gpa);
    try q.push(init.gpa, 2);
    std.debug.print("{d}\n", .{q.pop().?});
}
"#,
        explanation: "std.PriorityQueue virou unmanaged: inicialize com .empty, passe o alocador em push(gpa, x)/deinit(gpa) e use pop() no lugar de init/add/remove.",
        source: "notas oficiais 0.16.0 (PriorityQueue); lib/std/priority_queue.zig",
        triggers: &["priority_queue.PriorityQueue"],
        ..BASE
    },
    Card {
        id: "rand",
        before: r#"const std = @import("std");
pub fn main() !void {
    var p = std.rand.DefaultPrng.init(42);
    std.debug.print("{d}\n", .{p.random().int(u8)});
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var p = std.Random.DefaultPrng.init(42);
    std.debug.print("{d}\n", .{p.random().int(u8)});
}
"#,
        explanation: "std.rand foi renomeado para std.Random (ex.: std.Random.DefaultPrng.init(42)).",
        source: "lib/std/Random.zig",
        triggers: &["struct 'std' has no member named 'rand'"],
        ..BASE
    },
    Card {
        id: "random-io",
        before: r#"const std = @import("std");
pub fn main() !void {
    var chave: [16]u8 = undefined;
    std.crypto.random.bytes(&chave);
    std.debug.print("{d}\n", .{std.crypto.random.intRangeLessThan(u8, 0, 10)});
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var chave: [16]u8 = undefined;
    init.io.random(&chave);
    const src: std.Random.IoSource = .{ .io = init.io };
    const r = src.interface();
    std.debug.print("{d}\n", .{r.intRangeLessThan(u8, 0, 10)});
}
"#,
        explanation: "std.crypto.random saiu com a interface de I/O: use init.io.random(&buf) para bytes aleatórios ou std.Random.IoSource{ .io = init.io } para obter uma interface std.Random.",
        source: "notas oficiais 0.16.0 (Entropy); lib/std/Io.zig; lib/std/Random.zig",
        triggers: &["struct 'crypto' has no member named 'random'"],
        ..BASE
    },
    Card {
        id: "type-info",
        before: r#"const std = @import("std");
const P = struct { a: u8, b: bool };
pub fn main() void {
    inline for (@typeInfo(P).Struct.fields) |f| {
        std.debug.print("{s}: {s}\n", .{ f.name, @typeName(f.type) });
    }
}
"#,
        after: r#"const std = @import("std");
const P = struct { a: u8, b: bool };
pub fn main() void {
    const info = @typeInfo(P).@"struct";
    inline for (info.field_names, info.field_types) |nome, T| {
        std.debug.print("{s}: {s}\n", .{ nome, @typeName(T) });
    }
}
"#,
        explanation: "As tags de @typeInfo (std.lang.Type) passaram para minúsculas (ex.: .Struct -> .@\"struct\", .Enum -> .@\"enum\") e os campos de struct agora usam formato SoA (info.field_names, info.field_types).",
        source: "notas oficiais 0.17.0 (Struct-Of-Arrays Style for std.lang.Type); lib/std/lang.zig",
        triggers: &[
            "no field named 'Struct' in union 'lang.Type'",
            "no field named 'Enum' in union 'lang.Type'",
            "no field named 'Union' in union 'lang.Type'",
            "no field named 'Int' in union 'lang.Type'",
            "no field named 'Float' in union 'lang.Type'",
            "no field named 'Pointer' in union 'lang.Type'",
            "no field named 'Array' in union 'lang.Type'",
            "no field named 'Optional' in union 'lang.Type'",
            "no field named 'ErrorUnion' in union 'lang.Type'",
            "no field named 'ErrorSet' in union 'lang.Type'",
            "no field named 'Fn' in union 'lang.Type'",
            "no field named 'Vector' in union 'lang.Type'",
            "no field named 'Opaque' in union 'lang.Type'",
        ],
        patterns: &[Pattern::TypeInfoOldTag],
        ..BASE
    },
    Card {
        id: "void",
        before: r#"const std = @import("std");
pub fn main() !void {
    var m = std.AutoHashMap(u32, void).init(std.heap.page_allocator);
    defer m.deinit();
    try m.put(1, void{});
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var m = std.AutoHashMap(u32, void).init(std.heap.page_allocator);
    defer m.deinit();
    try m.put(1, {});
}
"#,
        explanation: "A sintaxe void{} foi removida da linguagem: use o valor vazio {} no lugar.",
        source: "notas oficiais 0.17.0 (void{} Syntax Removed)",
        triggers: &["type 'void' does not support array initialization syntax"],
        patterns: &[Pattern::VoidLiteral],
        ..BASE
    },
    Card {
        id: "builtins-renomeados",
        before: r#"const std = @import("std");
pub fn main() void {
    const E = enum(u8) { a, b };
    const e = @intToEnum(E, 1);
    std.debug.print("{d}\n", .{@enumToInt(e)});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const E = enum(u8) { a, b };
    const e: E = @fromBackingInt(1);
    std.debug.print("{d}\n", .{@backingInt(e)});
}
"#,
        explanation: "Builtins renomeados: @intToEnum -> @fromBackingInt, @enumToInt -> @backingInt (no 0.17 substituem @enumFromInt e @intFromEnum, que ainda compilam, mas são obsoletos), @floatToInt -> @trunc, @intToFloat -> @floatFromInt, @intToPtr -> @ptrFromInt, @ptrToInt -> @intFromPtr, @boolToInt -> @intFromBool, @errorToInt/@intToError -> @intFromError/@errorFromInt, @errSetCast -> @errorCast, @maximum/@minimum -> @max/@min, @byteOffsetOf -> @offsetOf, @setCold -> @branchHint. Os que convertem perdem o argumento de tipo: ele vem do contexto (const x: T = ...) ou de @as(T, ...). @fromBackingInt exige o inteiro exato do enum: com outro tipo, @fromBackingInt(@intCast(n)).",
        source: "notas oficiais 0.17.0; lib/std/zig/BuiltinFn.zig",
        triggers: &[
            "invalid builtin function: '@boolToInt'",
            "invalid builtin function: '@enumToInt'",
            "invalid builtin function: '@errorToInt'",
            "invalid builtin function: '@floatToInt'",
            "invalid builtin function: '@ptrToInt'",
            "invalid builtin function: '@intToEnum'",
            "invalid builtin function: '@intToError'",
            "invalid builtin function: '@intToFloat'",
            "invalid builtin function: '@intToPtr'",
            "invalid builtin function: '@errSetCast'",
            "invalid builtin function: '@byteOffsetOf'",
            "invalid builtin function: '@maximum'",
            "invalid builtin function: '@minimum'",
            "invalid builtin function: '@setCold'",
        ],
        ..BASE
    },
    Card {
        id: "for-indice",
        before: r#"const std = @import("std");
pub fn main() void {
    for ("abc") |c, i| {
        std.debug.print("{d}: {c}\n", .{ i, c });
    }
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    for ("abc", 0..) |c, i| {
        std.debug.print("{d}: {c}\n", .{ i, c });
    }
}
"#,
        explanation: "O índice do for não vem mais sozinho: inclua o intervalo 0.. na lista, for (itens, 0..) |x, i|. O mesmo formato percorre várias fatias de mesmo tamanho: for (a, b) |x, y|.",
        source: "lib/std/zig/AstGen.zig",
        triggers: &[
            "extra capture in for loop",
        ],
        patterns: &[Pattern::ForIndex],
        ..BASE
    },
    Card {
        id: "mem-sort",
        before: r#"const std = @import("std");
pub fn main() void {
    var a = [_]u8{ 3, 1, 2 };
    std.sort.sort(u8, &a, {}, std.sort.asc(u8));
    std.debug.print("{any}\n", .{a});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var a = [_]u8{ 3, 1, 2 };
    std.mem.sort(u8, &a, {}, std.sort.asc(u8));
    std.debug.print("{any}\n", .{a});
}
"#,
        explanation: "std.sort.sort saiu: use std.mem.sort (estável) ou std.mem.sortUnstable, com os mesmos argumentos; std.sort.asc e std.sort.desc continuam.",
        source: "lib/std/mem.zig; lib/std/sort.zig",
        triggers: &[
            "struct 'sort' has no member named 'sort'",
        ],
        ..BASE
    },
    Card {
        id: "json-parse",
        before: r#"const std = @import("std");
const P = struct { x: u8 };
pub fn main(init: std.process.Init) !void {
    var stream = std.json.TokenStream.init("{\"x\":1}");
    const p = try std.json.parse(P, &stream, .{ .allocator = init.gpa });
    defer std.json.parseFree(P, p, .{ .allocator = init.gpa });
    std.debug.print("{d}\n", .{p.x});
}
"#,
        after: r#"const std = @import("std");
const P = struct { x: u8 };
pub fn main(init: std.process.Init) !void {
    const p = try std.json.parseFromSlice(P, init.gpa, "{\"x\":1}", .{});
    defer p.deinit();
    std.debug.print("{d}\n", .{p.value.x});
}
"#,
        explanation: "std.json.parse/parseFree/TokenStream saíram: use std.json.parseFromSlice(T, gpa, texto, .{}), que devolve um Parsed(T); o valor fica em .value e deinit() libera tudo.",
        source: "lib/std/json/static.zig",
        triggers: &[
            "struct 'json' has no member named 'parse'",
            "struct 'json' has no member named 'parseFree'",
            "struct 'json' has no member named 'TokenStream'",
        ],
        ..BASE
    },
    Card {
        id: "process-exit",
        before: r#"const std = @import("std");
pub fn main() void {
    std.os.exit(0);
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    std.process.exit(0);
}
"#,
        explanation: "std.os.exit e std.posix.exit mudaram para std.process.exit.",
        source: "lib/std/process.zig",
        triggers: &[
            "struct 'posix' has no member named 'exit'",
            "struct 'os' has no member named 'exit'",
        ],
        ..BASE
    },
    Card {
        id: "ascii-nomes",
        before: r#"const std = @import("std");
pub fn main() void {
    std.debug.print("{} {}\n", .{ std.ascii.isAlNum('a'), std.ascii.isSpace(' ') });
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    std.debug.print("{} {}\n", .{ std.ascii.isAlphanumeric('a'), std.ascii.isWhitespace(' ') });
}
"#,
        explanation: "Funções de std.ascii com o nome por extenso: isAlNum -> isAlphanumeric, isAlpha -> isAlphabetic, isSpace -> isWhitespace, isCntrl -> isControl, isPunct -> isPunctuation, isGraph -> isGraphical.",
        source: "lib/std/ascii.zig",
        triggers: &[
            "struct 'ascii' has no member named 'isAlNum'",
            "struct 'ascii' has no member named 'isAlpha'",
            "struct 'ascii' has no member named 'isSpace'",
            "struct 'ascii' has no member named 'isCntrl'",
            "struct 'ascii' has no member named 'isPunct'",
            "struct 'ascii' has no member named 'isGraph'",
        ],
        ..BASE
    },
    Card {
        id: "math-abs",
        before: r#"const std = @import("std");
pub fn main() void {
    const x: i8 = -5;
    std.debug.print("{d}\n", .{std.math.absCast(x)});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const x: i8 = -5;
    std.debug.print("{d}\n", .{@abs(x)});
}
"#,
        explanation: "std.math.absCast, absInt, fabs e o builtin @fabs deram lugar ao builtin @abs, que para inteiro com sinal devolve o tipo sem sinal de mesmo tamanho.",
        source: "lib/std/math.zig; lib/std/zig/BuiltinFn.zig",
        triggers: &[
            "invalid builtin function: '@fabs'",
            "struct 'math' has no member named 'absCast'",
            "struct 'math' has no member named 'absInt'",
            "struct 'math' has no member named 'fabs'",
        ],
        ..BASE
    },
    Card {
        id: "atomic-value",
        before: r#"const std = @import("std");
pub fn main() void {
    var n = std.atomic.Atomic(u32).init(0);
    _ = n.fetchAdd(1, .monotonic);
    std.debug.print("{d}\n", .{n.load(.monotonic)});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var n: std.atomic.Value(u32) = .init(0);
    _ = n.fetchAdd(1, .monotonic);
    std.debug.print("{d}\n", .{n.load(.monotonic)});
}
"#,
        explanation: "std.atomic.Atomic(T) agora se chama std.atomic.Value(T); as ordens de memória são minúsculas (.monotonic, .acquire, .seq_cst).",
        source: "lib/std/atomic.zig",
        triggers: &[
            "struct 'atomic' has no member named 'Atomic'",
        ],
        ..BASE
    },
    Card {
        id: "usingnamespace",
        before: r#"const std = @import("std");
const A = struct {
    pub const x = 1;
};
usingnamespace A;
pub fn main() void {
    std.debug.print("{d}\n", .{x});
}
"#,
        after: r#"const std = @import("std");
const A = struct {
    pub const x = 1;
};
const x = A.x;
pub fn main() void {
    std.debug.print("{d}\n", .{x});
}
"#,
        explanation: "usingnamespace foi removido da linguagem: declare explicitamente cada nome usado (pub const x = A.x;) ou acesse pelo namespace (A.x). O erro do compilador é genérico (expected ',' after field).",
        source: "notas oficiais 0.15.1",
        patterns: &[Pattern::Keyword("usingnamespace")],
        ..BASE
    },
    Card {
        id: "dir-metodos",
        before: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const dir = std.Io.Dir.cwd();
    dir.makeDir("anvil-d") catch {};
    const caminho = try dir.realpathAlloc(init.gpa, ".");
    defer init.gpa.free(caminho);
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const dir = std.Io.Dir.cwd();
    dir.createDir(io, "anvil-d", .default_dir) catch {};
    const caminho = try dir.realPathFileAlloc(io, ".", init.gpa);
    defer init.gpa.free(caminho);
}
"#,
        explanation: "Métodos de std.Io.Dir com nome novo, todos com io: makeDir -> createDir(io, nome, .default_dir), makePath -> createDirPath(io, caminho), makeOpenPath -> createDirPathOpen(io, caminho, .{}), realpath/realpathAlloc -> realPathFile/realPathFileAlloc(io, caminho, gpa), openIterableDir -> openDir(io, nome, .{ .iterate = true }).",
        source: "notas oficiais 0.16.0; lib/std/Io/Dir.zig",
        triggers: &[
            "named 'makeDir' in 'Io.Dir'",
            "named 'makePath' in 'Io.Dir'",
            "named 'makeOpenPath' in 'Io.Dir'",
            "named 'realpath' in 'Io.Dir'",
            "named 'realpathAlloc' in 'Io.Dir'",
            "named 'openIterableDir' in 'Io.Dir'",
        ],
        ..BASE
    },
    Card {
        id: "reader-writer-metodos",
        before: r#"const std = @import("std");
pub fn main() !void {
    var r: std.Io.Reader = .fixed("a\nbc");
    var buf: [16]u8 = undefined;
    while (try r.readUntilDelimiterOrEof(&buf, '\n')) |linha| {
        std.debug.print("{s}\n", .{linha});
    }
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var r: std.Io.Reader = .fixed("a\nbc");
    while (try r.takeDelimiter('\n')) |linha| {
        std.debug.print("{s}\n", .{linha});
    }
}
"#,
        explanation: "Métodos novos de std.Io.Reader: readUntilDelimiterOrEof -> takeDelimiter (null no fim), readUntilDelimiter -> takeDelimiterExclusive/Inclusive, readByte -> takeByte, readInt -> takeInt, readNoEof -> readSliceAll, readAll/read -> readSliceShort, readAllAlloc -> allocRemaining(gpa, .limited(n)), skipBytes -> discardAll. Em std.Io.Writer: writeByteNTimes -> splatByteAll. file.reader(io, &buf) devolve um File.Reader: chame pelo .interface.",
        source: "notas oficiais 0.15.1 (Writergate); lib/std/Io/Reader.zig",
        triggers: &[
            "named 'readUntilDelimiterOrEof' in 'Io.Reader'",
            "named 'readUntilDelimiter' in 'Io.Reader'",
            "named 'readUntilDelimiterAlloc' in 'Io.Reader'",
            "named 'readUntilDelimiterOrEofAlloc' in 'Io.Reader'",
            "named 'streamUntilDelimiter' in 'Io.Reader'",
            "named 'readByte' in 'Io.Reader'",
            "named 'readInt' in 'Io.Reader'",
            "named 'readNoEof' in 'Io.Reader'",
            "named 'readAll' in 'Io.Reader'",
            "named 'read' in 'Io.Reader'",
            "named 'readAllAlloc' in 'Io.Reader'",
            "named 'skipBytes' in 'Io.Reader'",
            "named 'writeByteNTimes' in 'Io.Writer'",
            "named 'writeBytesNTimes' in 'Io.Writer'",
            "in 'Io.File.Reader'",
        ],
        ..BASE
    },
    Card {
        id: "math-builtins",
        before: r#"const std = @import("std");
pub fn main() void {
    const a: f32 = 2;
    std.debug.print("{d} {d}\n", .{ std.math.max(a, 1), std.math.min(a, 1) });
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const a: f32 = 2;
    std.debug.print("{d} {d}\n", .{ @max(a, 1), @min(a, 1) });
}
"#,
        explanation: "std.math.max, min e ln deram lugar a builtins: @max(a, b), @min(a, b) e @log(x). Para limitar a um intervalo, std.math.clamp continua.",
        source: "lib/std/math.zig; lib/std/zig/BuiltinFn.zig",
        triggers: &[
            "struct 'math' has no member named 'max'",
            "struct 'math' has no member named 'min'",
            "struct 'math' has no member named 'ln'",
        ],
        ..BASE
    },
    Card {
        id: "mem-set",
        before: r#"const std = @import("std");
pub fn main() void {
    var a: [2]u8 = undefined;
    std.mem.set(u8, &a, 0);
    std.debug.print("{any}\n", .{a});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var a: [2]u8 = undefined;
    @memset(&a, 0);
    std.debug.print("{any}\n", .{a});
}
"#,
        explanation: "std.mem.set foi removido: use o builtin @memset(fatia, valor), sem o tipo.",
        source: "lib/std/mem.zig; lib/std/zig/BuiltinFn.zig",
        triggers: &[
            "struct 'mem' has no member named 'set'",
        ],
        ..BASE
    },
    Card {
        id: "mem-int-endian",
        before: r#"const std = @import("std");
pub fn main() void {
    var b: [2]u8 = undefined;
    std.mem.writeIntBig(u16, &b, 1);
    std.debug.print("{d}\n", .{std.mem.readIntLittle(u16, &b)});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    var b: [2]u8 = undefined;
    std.mem.writeInt(u16, &b, 1, .big);
    std.debug.print("{d}\n", .{std.mem.readInt(u16, &b, .little)});
}
"#,
        explanation: "readIntBig/Little/Native e writeIntBig/Little/Native viraram std.mem.readInt(T, &buf, .big) e std.mem.writeInt(T, &buf, valor, .little): a ordem dos bytes é o último argumento. O buffer é um ponteiro para array do tamanho exato (fatia[0..2]).",
        source: "lib/std/mem.zig",
        triggers: &[
            "struct 'mem' has no member named 'readIntBig'",
            "struct 'mem' has no member named 'readIntLittle'",
            "struct 'mem' has no member named 'readIntNative'",
            "struct 'mem' has no member named 'writeIntBig'",
            "struct 'mem' has no member named 'writeIntLittle'",
            "struct 'mem' has no member named 'writeIntNative'",
        ],
        ..BASE
    },
    Card {
        id: "static-string-map",
        before: r#"const std = @import("std");
pub fn main() void {
    const mapa = std.ComptimeStringMap(u8, .{.{ "a", 1 }});
    std.debug.print("{?d}\n", .{mapa.get("a")});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const mapa: std.StaticStringMap(u8) = .initComptime(.{.{ "a", 1 }});
    std.debug.print("{?d}\n", .{mapa.get("a")});
}
"#,
        explanation: "std.ComptimeStringMap(V, pares) virou std.StaticStringMap(V).initComptime(pares); get, has e keys continuam.",
        source: "lib/std/static_string_map.zig",
        triggers: &[
            "struct 'std' has no member named 'ComptimeStringMap'",
        ],
        ..BASE
    },
    Card {
        id: "thread-sync",
        before: r#"const std = @import("std");
pub fn main() void {
    var trava: std.Thread.RwLock = .{};
    trava.lock();
    trava.unlock();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    var trava: std.Io.RwLock = .init;
    try trava.lock(io);
    trava.unlock(io);
    var evento: std.Io.Event = .unset;
    evento.set(io);
    try evento.wait(io);
}
"#,
        explanation: "Sincronização saiu de std.Thread e foi para std.Io, recebendo io em cada chamada: RwLock -> std.Io.RwLock (.init), Semaphore -> std.Io.Semaphore (.{}), ResetEvent -> std.Io.Event (.unset, set/wait/reset), Futex.wait/wake -> io.futexWait/io.futexWake.",
        source: "notas oficiais 0.16.0; lib/std/Io.zig",
        triggers: &[
            "struct 'Thread' has no member named 'RwLock'",
            "struct 'Thread' has no member named 'Semaphore'",
            "struct 'Thread' has no member named 'ResetEvent'",
            "struct 'Thread' has no member named 'Futex'",
        ],
        ..BASE
    },
    Card {
        id: "posix-arquivos",
        before: r#"const std = @import("std");
pub fn main() void {
    _ = std.posix.write(1, "oi\n") catch {};
    std.posix.close(9);
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const saida = std.Io.File.stdout();
    try saida.writeStreamingAll(io, "oi\n");
    const arq = std.Io.Dir.cwd().openFile(io, "a", .{}) catch return;
    arq.close(io);
}
"#,
        explanation: "std.posix perdeu as funções de alto nível (open, write, close, isatty, socket...): use std.Io.Dir/std.Io.File (openFile, writeStreamingAll, close(io), isTty(io)) e std.Io.net para rede. Para a chamada crua do sistema, std.os.linux ou std.c.",
        source: "notas oficiais 0.16.0; lib/std/posix.zig",
        triggers: &[
            "struct 'posix' has no member named 'open'",
            "struct 'posix' has no member named 'write'",
            "struct 'posix' has no member named 'close'",
            "struct 'posix' has no member named 'isatty'",
            "struct 'posix' has no member named 'socket'",
            "struct 'posix' has no member named 'connect'",
            "struct 'posix' has no member named 'accept'",
            "struct 'posix' has no member named 'bind'",
            "struct 'posix' has no member named 'listen'",
            "struct 'posix' has no member named 'fstat'",
            "struct 'posix' has no member named 'unlink'",
            "struct 'posix' has no member named 'mkdir'",
            "struct 'posix' has no member named 'pipe'",
            "struct 'posix' has no member named 'dup2'",
            "struct 'posix' has no member named 'fork'",
            "struct 'posix' has no member named 'execveZ'",
            "struct 'posix' has no member named 'waitpid'",
            "struct 'posix' has no member named 'ftruncate'",
        ],
        ..BASE
    },
    Card {
        id: "deque",
        before: r#"const std = @import("std");
pub fn main() !void {
    var fila = std.fifo.LinearFifo(u8, .Dynamic).init(std.heap.page_allocator);
    defer fila.deinit();
    try fila.writeItem(1);
    _ = fila.readItem();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var fila: std.Deque(u8) = .empty;
    defer fila.deinit(init.gpa);
    try fila.pushBack(init.gpa, 1);
    _ = fila.popFront();
}
"#,
        explanation: "std.fifo e std.RingBuffer foram removidos: para fila use std.Deque(T), com .empty, pushBack(gpa, x) e popFront(); para bytes em fluxo, o buffer de std.Io.Reader/Writer. std.SegmentedList também saiu, sem substituto direto (std.ArrayList, ou std.heap.MemoryPool se os ponteiros precisam ser estáveis).",
        source: "lib/std/deque.zig",
        triggers: &[
            "struct 'std' has no member named 'fifo'",
            "struct 'std' has no member named 'RingBuffer'",
            "struct 'std' has no member named 'SegmentedList'",
        ],
        ..BASE
    },
    Card {
        id: "compress-flate",
        before: r#"const std = @import("std");
pub fn main() !void {
    var r: std.Io.Reader = .fixed("");
    var d = std.compress.gzip.decompressor(&r);
    _ = &d;
}
"#,
        after: r#"const std = @import("std");
pub fn main() !void {
    var r: std.Io.Reader = .fixed("");
    var janela: [std.compress.flate.max_window_len]u8 = undefined;
    var d: std.compress.flate.Decompress = .init(&r, .gzip, &janela);
    _ = &d.reader;
}
"#,
        explanation: "std.compress.gzip e std.compress.zlib foram unidos em std.compress.flate: Decompress.init(&entrada, .gzip/.zlib/.raw, &janela), com buffer de flate.max_window_len; leia pelo campo .reader (um std.Io.Reader).",
        source: "notas oficiais 0.15.1; lib/std/compress/flate.zig",
        triggers: &[
            "struct 'compress' has no member named 'gzip'",
            "struct 'compress' has no member named 'zlib'",
        ],
        ..BASE
    },
    Card {
        id: "memory-pool",
        before: r#"const std = @import("std");
pub fn main() !void {
    var pool = std.heap.MemoryPool(u32).init(std.heap.page_allocator);
    defer pool.deinit();
    _ = try pool.create();
}
"#,
        after: r#"const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var pool: std.heap.MemoryPool(u32) = .empty;
    defer pool.deinit(init.gpa);
    _ = try pool.create(init.gpa);
}
"#,
        explanation: "std.heap.MemoryPool não guarda mais o alocador: comece com .empty (ou initCapacity(gpa, n)) e passe gpa em create e deinit; destroy(ptr) continua sem ele.",
        source: "lib/std/heap/memory_pool.zig",
        triggers: &[
            "struct 'heap.memory_pool.",
        ],
        ..BASE
    },
    Card {
        id: "builtins-argumentos",
        before: r#"const std = @import("std");
pub fn main() void {
    const P = struct { a: u8 };
    var p: P = .{ .a = 1 };
    const q = @fieldParentPtr(P, "a", &p.a);
    const v = @splat(4, @as(u8, 1));
    std.debug.print("{d} {any}\n", .{ q.a, v });
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const P = struct { a: u8 };
    var p: P = .{ .a = 1 };
    const q: *P = @fieldParentPtr("a", &p.a);
    const v: @Vector(4, u8) = @splat(1);
    const soma = @addWithOverflow(@as(u8, 255), 2);
    std.debug.print("{d} {any} {d} {d}\n", .{ q.a, v, soma[0], soma[1] });
}
"#,
        explanation: "Builtins que perderam argumentos: @fieldParentPtr(\"campo\", ptr) e @splat(x) tiram o tipo do contexto (const p: *T = ...); @addWithOverflow(a, b), e os de sub, mul e shl, devolvem a tupla { resultado, bit de estouro } em vez de receber o ponteiro; @call(.auto, f, args) recebe o modificador direto; @export recebe um ponteiro: @export(&f, .{ .name = \"f\" }).",
        source: "lib/std/zig/BuiltinFn.zig",
        patterns: &[Pattern::Seq(&["@call", "(", ".", "{"]), Pattern::BuiltinArgs("@fieldParentPtr", 3), Pattern::BuiltinArgs("@splat", 2), Pattern::BuiltinArgs("@addWithOverflow", 4), Pattern::BuiltinArgs("@subWithOverflow", 4), Pattern::BuiltinArgs("@mulWithOverflow", 4), Pattern::BuiltinArgs("@shlWithOverflow", 4)],
        ..BASE
    },
    Card {
        id: "asm-clobbers",
        before: r#"pub fn main() void {
    asm volatile ("" ::: "memory");
}
"#,
        after: r#"pub fn main() void {
    asm volatile ("" ::: .{ .memory = true });
}
"#,
        explanation: "Os clobbers do asm não são mais textos: use uma struct, ::: .{ .memory = true, .rcx = true }.",
        source: "notas oficiais 0.15.1; lib/std/lang/assembly.zig",
        triggers: &[
            "expected type 'lang.assembly.Clobbers",
        ],
        patterns: &[Pattern::AsmClobberText],
        ..BASE
    },
    Card {
        id: "fn-ponteiro",
        before: r#"fn a() void {}
pub fn main() void {
    var f: fn () void = a;
    f = a;
    f();
}
"#,
        after: r#"fn a() void {}
pub fn main() void {
    var f: *const fn () void = a;
    f = &a;
    f();
}
"#,
        explanation: "fn () void é um tipo só de comptime: variável, campo ou argumento escolhido em execução usa o ponteiro *const fn () void. A chamada f() não muda.",
        source: "lib/std/zig/AstGen.zig",
        triggers: &[
            "variable of type 'fn (",
        ],
        ..BASE
    },
    Card {
        id: "meta-nomes",
        before: r#"const std = @import("std");
pub fn main() void {
    const E = enum { a };
    const S = struct { x: u8 };
    std.debug.print("{s} {d}\n", .{ std.meta.tagName(E.a), std.meta.fields(S).len });
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    const E = enum { a };
    const S = struct { x: u8 };
    std.debug.print("{s}\n", .{@tagName(E.a)});
    const info = @typeInfo(S).@"struct";
    inline for (info.field_names, info.field_types) |nome, tipo| {
        std.debug.print("{s}: {s}\n", .{ nome, @typeName(tipo) });
    }
}
"#,
        explanation: "std.meta.fields saiu em favor de @typeInfo, que no 0.17 traz listas paralelas: @typeInfo(S).@\"struct\".field_names e .field_types (só os nomes: std.meta.fieldNames(S)). std.meta.tagName virou @tagName, e std.meta.trait saiu: compare @typeInfo(T) direto.",
        source: "lib/std/meta.zig; lib/std/lang.zig",
        triggers: &[
            "struct 'meta' has no member named 'tagName'",
            "struct 'meta' has no member named 'trait'",
            "deprecated in favor of @typeInfo",
        ],
        ..BASE
    },
    Card {
        id: "crypto-timing",
        before: r#"const std = @import("std");
pub fn main() void {
    std.debug.print("{}\n", .{std.crypto.utils.timingSafeEql([1]u8, .{1}, .{1})});
}
"#,
        after: r#"const std = @import("std");
pub fn main() void {
    std.debug.print("{}\n", .{std.crypto.timing_safe.eql([1]u8, .{1}, .{1})});
}
"#,
        explanation: "std.crypto.utils virou std.crypto.timing_safe: timingSafeEql -> eql, timingSafeCompare -> compare. secureZero agora é std.crypto.secureZero.",
        source: "lib/std/crypto/timing_safe.zig; lib/std/crypto.zig",
        triggers: &[
            "struct 'crypto' has no member named 'utils'",
        ],
        ..BASE
    },
];

/// Métodos antigos de tipos da std, tirados dos triggers `named 'M' in 'T'`:
/// (método, tipo, ficha).
pub fn old_methods() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    CARDS.iter().flat_map(|card| {
        card.triggers.iter().filter_map(move |t| {
            let (method, ty) = t.strip_prefix("named '")?.split_once("' in '")?;
            Some((method, ty.strip_suffix('\'')?, card.id))
        })
    })
}

/// Funções da std que passaram a receber `io` ou o alocador: arquivo da
/// declaração (na nota do compilador) e a ficha que explica a mudança.
const CHANGED_ARGUMENTS: &[(&str, &str)] = &[
    ("/lib/std/array_list.zig", "arraylist"),
    ("/lib/std/Io/Dir.zig", "fs-cwd"),
    ("/lib/std/Io/File.zig", "fs-cwd"),
    ("/lib/std/process/Child.zig", "child-spawn"),
];

/// Fichas de um erro que nenhum trigger reconhece: pelo nome extinto da std,
/// pela função da std chamada sem um argumento novo ou pela sintaxe antiga na
/// linha apontada (a mesma que o `scan` acusa).
fn cards_by_context<'a>(
    d: &'a crate::diagnostics::Diagnostic,
    scanned: &mut std::collections::HashMap<&'a str, Vec<(u32, &'static str)>>,
) -> Vec<&'static str> {
    let declared_in = |part: &str| d.notes.iter().any(|n| n.file.contains(part));
    if let Some((owner, name)) = d.message.split_once("' has no member named '") {
        let owner = owner.rsplit('\'').next().unwrap_or_default();
        // Só tipos da própria std: o projeto pode ter um `net.zig` dele.
        if declared_in("/lib/std/") {
            let owner = owner.strip_prefix("std").unwrap_or(owner);
            let dot = if owner.is_empty() { "" } else { "." };
            let path = format!("std{dot}{owner}.{}", name.trim_end_matches('\''));
            return crate::search::extinct_card(&path).map(|c| c.id).into_iter().collect();
        }
    }
    // `const x = @intCast(y);`: falta o tipo de destino.
    if d.message.ends_with(" must have a known result type") {
        return vec!["cast"];
    }
    // `.{}` em tipo que hoje começa com `.empty`.
    if d.message == "missing struct field: items" && declared_in("/lib/std/array_list.zig") {
        return vec!["arraylist"];
    }
    if let Some((expected, found)) = d
        .message
        .strip_prefix("member function expected ")
        .and_then(|rest| rest.split_once(" argument(s), found "))
    {
        // Argumento sobrando não é falta do `io` ou do alocador.
        let missing = matches!((expected.parse::<u32>(), found.parse::<u32>()), (Ok(e), Ok(f)) if f < e);
        if !missing {
            return Vec::new();
        }
        let found = CHANGED_ARGUMENTS.iter().find(|(file, _)| declared_in(file));
        return found.map(|(_, id)| *id).into_iter().collect();
    }
    // Cada arquivo é lido uma vez só, por mais erros que tenha.
    let found = scanned.entry(&d.file).or_insert_with(|| crate::scan::cards_by_line(Path::new(&d.file)));
    found.iter().filter(|(line, _)| *line == d.line).map(|(_, id)| *id).collect()
}

/// Fichas cujos triggers casam alguma mensagem de diagnóstico; para as
/// mensagens sem trigger, as de [`cards_by_context`]. Mantém a ordem de
/// `CARDS` e devolve cada ficha no máximo uma vez.
pub fn matching_cards(diags: &[crate::diagnostics::Diagnostic]) -> Vec<&'static Card> {
    let triggered =
        |card: &Card, d: &crate::diagnostics::Diagnostic| card.triggers.iter().any(|t| d.message.contains(t));
    let mut scanned = std::collections::HashMap::new();
    let by_context: Vec<&str> = diags
        .iter()
        .filter(|d| !CARDS.iter().any(|c| triggered(c, d)))
        .flat_map(|d| cards_by_context(d, &mut scanned))
        .collect();
    CARDS
        .iter()
        .filter(|card| by_context.contains(&card.id) || diags.iter().any(|d| triggered(card, d)))
        .collect()
}

/// Resultado da verificação de uma ficha contra um Zig instalado.
#[derive(Debug)]
pub struct CardCheck {
    /// O trecho antigo falhou ao compilar.
    pub before_failed: bool,
    /// O erro do trecho antigo casa algum trigger da ficha.
    pub trigger_matched: bool,
    /// O trecho novo compilou.
    pub after_compiled: bool,
    pub before_stderr: String,
    pub after_stderr: String,
}

fn first_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .find(|l| l.contains("error:"))
        .unwrap_or(stderr.lines().next().unwrap_or(""))
        .chars()
        .take(200)
        .collect()
}

impl CardCheck {
    /// Problemas encontrados (vazio = ficha válida nesse Zig).
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if !self.before_failed {
            p.push("o trecho antigo compila (não serve)".to_string());
        } else if !self.trigger_matched {
            p.push(format!(
                "erro do antes não casa os triggers: {}",
                first_error_line(&self.before_stderr)
            ));
        }
        if !self.after_compiled {
            p.push(format!(
                "o trecho novo não compila: {}",
                first_error_line(&self.after_stderr)
            ));
        }
        p
    }
}

/// Roda o Zig com os argumentos dados; devolve (sucesso, stderr).
fn run_zig(
    zig: &Path,
    args: &[String],
    cwd: &Path,
    global_cache: &Path,
) -> Result<(bool, String), String> {
    let out = Command::new(zig)
        .args(args)
        .current_dir(cwd)
        .env("ZIG_GLOBAL_CACHE_DIR", global_cache)
        .output()
        .map_err(|e| format!("falha ao executar {}: {e}", zig.display()))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Verifica os dois lados de uma ficha com o Zig da toolchain dada:
/// o "antes" precisa falhar (com erro que casa um trigger) e o "agora"
/// compilar. `global_cache` é compartilhado entre verificações para
/// reaproveitar a compilação da std. Usado pelo teste e por `update`.
pub fn check_card(tc: &Toolchain, card: &Card, global_cache: &Path) -> Result<CardCheck, String> {
    let dir = std::env::temp_dir().join(format!("anvil-card-{}-{}", std::process::id(), card.id));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", card.id))?;
    let result = verify_sides(tc, card, &dir, global_cache);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn verify_sides(
    tc: &Toolchain,
    card: &Card,
    dir: &Path,
    global_cache: &Path,
) -> Result<CardCheck, String> {
    let mut sides = Vec::new();
    for (side, content, extras) in [
        ("before", card.before, card.extra_before),
        ("after", card.after, card.extra_after),
    ] {
        let (ok, stderr) = match card.kind {
            Kind::Exe => {
                let file = dir.join(format!("{side}.zig"));
                std::fs::write(&file, content).map_err(|e| e.to_string())?;
                run_zig(
                    &tc.zig,
                    &[
                        "build-exe".to_string(),
                        file.to_string_lossy().into_owned(),
                        "--color".to_string(),
                        "off".to_string(),
                        "--cache-dir".to_string(),
                        dir.join(format!("cache-{side}")).to_string_lossy().into_owned(),
                        "-fno-emit-bin".to_string(),
                    ],
                    dir,
                    global_cache,
                )?
            }
            Kind::Build => {
                let proj = dir.join(side);
                std::fs::create_dir_all(&proj).map_err(|e| e.to_string())?;
                std::fs::write(proj.join("build.zig"), content).map_err(|e| e.to_string())?;
                for (name, text) in extras {
                    std::fs::write(proj.join(name), text).map_err(|e| e.to_string())?;
                }
                run_zig(
                    &tc.zig,
                    &[
                        "build".to_string(),
                        "--color".to_string(),
                        "off".to_string(),
                        "--cache-dir".to_string(),
                        proj.join(".zig-cache").to_string_lossy().into_owned(),
                    ],
                    &proj,
                    global_cache,
                )?
            }
        };
        sides.push((ok, stderr));
    }
    let (before_ok, before_stderr) = sides.remove(0);
    let (after_ok, after_stderr) = sides.remove(0);
    Ok(CardCheck {
        before_failed: !before_ok,
        trigger_matched: card.triggers.is_empty()
            || card.triggers.iter().any(|t| before_stderr.contains(t)),
        after_compiled: after_ok,
        before_stderr,
        after_stderr,
    })
}

/// Teto de caracteres da explicação por linha no índice do `zig_cards`.
pub const INDEX_EXPLANATION_MAX_CHARS: usize = 110;
/// Teto de fichas inteiras devolvidas numa busca filtrada.
pub const MAX_FILTERED_CARDS: usize = 8;

/// Corta `s` em no máximo `max_chars` caracteres, acrescentando `...`.
fn truncate_chars(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let keep = max_chars.saturating_sub(3);
    let cut = flat
        .char_indices()
        .nth(keep)
        .map(|(i, _)| i)
        .unwrap_or(flat.len());
    format!("{}...", flat[..cut].trim_end())
}

/// Índice compacto das fichas: uma linha por ficha ("id: explicação"),
/// com a explicação cortada em `INDEX_EXPLANATION_MAX_CHARS` caracteres,
/// e no fim como pedir a ficha inteira.
pub fn format_index() -> String {
    let mut out = String::new();
    for card in CARDS {
        let exp = truncate_chars(card.explanation, INDEX_EXPLANATION_MAX_CHARS);
        out.push_str(card.id);
        out.push_str(": ");
        out.push_str(&exp);
        out.push('\n');
    }
    out.push_str(
        "\nPara ver a ficha inteira (before/after), chame zig_cards com term=\"<id>\" ou um termo de busca.",
    );
    out
}

/// Filtra fichas por `term` (sem diferenciar maiúsculas): id exato traz só
/// aquela; senão busca no id, na explicação e no before.
pub fn filter_cards(term: &str) -> Vec<&'static Card> {
    let q = term.trim();
    if let Some(exact) = CARDS.iter().find(|c| c.id.eq_ignore_ascii_case(q)) {
        return vec![exact];
    }
    let needle = q.to_lowercase();
    CARDS
        .iter()
        .filter(|c| {
            c.id.to_lowercase().contains(&needle)
                || c.explanation.to_lowercase().contains(&needle)
                || c.before.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Formata as fichas filtradas por `term` (até `MAX_FILTERED_CARDS`), em JSON
/// formatado (CLI) ou compacto (MCP). Sem casamento devolve aviso em texto.
pub fn format_filtered(term: &str, pretty: bool) -> Result<String, String> {
    let matched = filter_cards(term);
    if matched.is_empty() {
        return Ok(format!("Nenhuma ficha encontrada para \"{term}\"."));
    }
    let total = matched.len();
    let shown = &matched[..total.min(MAX_FILTERED_CARDS)];
    let mut out = if pretty {
        serde_json::to_string_pretty(shown)
    } else {
        serde_json::to_string(shown)
    }
    .map_err(|e| format!("Falha ao serializar fichas: {e}"))?;
    if total > MAX_FILTERED_CARDS {
        let omitted = total - MAX_FILTERED_CARDS;
        let resto = if omitted == 1 {
            "Mais 1 ficha ficou de fora; refine o termo ou informe o id exato.".to_string()
        } else {
            format!("Mais {omitted} fichas ficaram de fora; refine o termo ou informe o id exato.")
        };
        out.push('\n');
        out.push_str(&resto);
    }
    Ok(out)
}

/// Ponto de entrada do comando `cards` no CLI: sem opção imprime todas as
/// fichas como JSON formatado; com `--grep` filtra e limita a 8.
pub fn run(grep: Option<&str>) -> ExitCode {
    let result = match grep {
        None => serde_json::to_string_pretty(CARDS)
            .map_err(|e| format!("Falha ao serializar fichas: {e}")),
        Some(term) => format_filtered(term, true),
    };
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pelo_menos_trinta_fichas_com_ids_unicos() {
        assert!(CARDS.len() >= 30, "só {} fichas", CARDS.len());
        let mut ids: Vec<&str> = CARDS.iter().map(|c| c.id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n, "ids repetidos");
        // As cinco fichas originais continuam no início, na ordem.
        assert_eq!(
            &CARDS[..5].iter().map(|c| c.id).collect::<Vec<_>>(),
            &["fs-cwd", "process-args", "heap-gpa", "thread-sleep", "child-run"]
        );
    }

    #[test]
    fn fichas_tem_conteudo_nao_vazio_lados_diferentes_e_source() {
        for card in CARDS {
            assert!(!card.before.trim().is_empty(), "{}: before vazio", card.id);
            assert!(!card.after.trim().is_empty(), "{}: after vazio", card.id);
            assert!(!card.explanation.trim().is_empty(), "{}: explicação vazia", card.id);
            assert!(
                !card.triggers.is_empty() || !card.patterns.is_empty(),
                "{}: sem triggers nem patterns",
                card.id
            );
            // R6: origem nas notas oficiais ou na lib/std.
            assert!(
                card.source.contains("notas") || card.source.contains("lib/std"),
                "{}: source inválido: {}",
                card.id,
                card.source
            );
            let differs = match card.kind {
                Kind::Exe => card.before != card.after,
                Kind::Build => {
                    (card.before, card.extra_before) != (card.after, card.extra_after)
                }
            };
            assert!(differs, "{}: lados iguais", card.id);
        }
    }

    #[test]
    fn json_publico_tem_apenas_os_cinco_campos() {
        let json = serde_json::to_value(CARDS).unwrap();
        for card in json.as_array().unwrap() {
            let obj = card.as_object().unwrap();
            let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
            keys.sort();
            assert_eq!(keys, vec!["after", "before", "explanation", "id", "source"]);
        }
    }

    fn diag(message: &str) -> crate::diagnostics::Diagnostic {
        crate::diagnostics::Diagnostic {
            file: "x.zig".into(),
            line: 1,
            column: 1,
            message: message.into(),
            detail: None,
            notes: Vec::new(),
        }
    }

    #[test]
    fn cada_erro_verificado_casa_a_sua_ficha() {
        let casos = [
            ("root source file struct 'fs' has no member named 'cwd'", "fs-cwd"),
            ("root source file struct 'process' has no member named 'argsAlloc'", "process-args"),
            ("root source file struct 'heap' has no member named 'GeneralPurposeAllocator'", "heap-gpa"),
            ("root source file struct 'Thread' has no member named 'sleep'", "thread-sleep"),
            ("root source file struct 'process.Child' has no member named 'run'", "child-run"),
            ("root source file struct 'std' has no member named 'StringArrayHashMap'", "array-hash-map"),
            ("binary operator '*' has whitespace on one side, but not the other", "array-mult"),
            ("struct 'array_list.Aligned(u8,null)' has no member named 'init'", "arraylist"),
            ("root source file struct 'std' has no member named 'BoundedArray'", "arraylist-bounded"),
            ("root source file struct 'ascii' has no member named 'indexOfIgnoreCase'", "ascii-find"),
            ("root source file struct 'fs' has no member named 'cwd'", "buffered-reader"),
            ("root source file struct 'process.Child' has no member named 'init'", "child-spawn"),
            ("root source file struct 'std' has no member named 'io'", "fixed-buffer-stream"),
            ("no field or member function named 'read' in 'Io.File'", "fs-file-read"),
            ("root source file struct 'fs' has no member named 'cwd'", "fs-file-write"),
            ("root source file struct 'fs' has no member named 'cwd'", "fs-makepath"),
            ("root source file struct 'fs' has no member named 'cwd'", "fs-read-file-alloc"),
            ("root source file struct 'mem' has no member named 'page_size'", "heap-page-size"),
            ("root source file struct 'heap' has no member named 'stackFallback'", "heap-stack-fallback"),
            ("root source file struct 'heap' has no member named 'ThreadSafeAllocator'", "heap-threadsafe"),
            ("missing struct field: io", "http-client"),
            ("root source file struct 'json' has no member named 'stringifyAlloc'", "json-stringify"),
            ("root source file struct 'std' has no member named 'net'", "net-connect"),
            ("root source file struct 'std' has no member named 'net'", "net-listen"),
            ("root source file struct 'process' has no member named 'getCwd'", "process-cwd-path"),
            ("root source file struct 'process' has no member named 'getEnvVarOwned'", "process-env"),
            ("root source file struct 'std' has no member named 'io'", "stdin-read"),
            ("root source file struct 'std' has no member named 'io'", "stdout-print"),
            ("root source file struct 'Thread' has no member named 'Mutex'", "thread-mutex"),
            ("root source file struct 'Thread' has no member named 'Pool'", "thread-pool"),
            ("root source file struct 'time' has no member named 'Timer'", "time-timer"),
            ("root source file struct 'time' has no member named 'timestamp'", "time-timestamp"),
            ("root source file struct 'meta' has no member named 'Int'", "type-int"),
            ("invalid builtin function: '@Type'", "type-reify"),
            ("root source file struct 'meta' has no member named 'Tuple'", "type-tuple"),
            ("root source file struct 'zon.parse' has no member named 'fromSliceAlloc'", "zon-parse"),
            ("no field named 'root_source_file' in struct 'Build.ExecutableOptions'", "build-root-module"),
            ("missing top-level 'fingerprint' field; suggested value: 0xd642dfa086deb48d", "build-zon-fingerprint"),
            ("expected enum literal", "build-zon-name"),
            ("no field or member function named 'addStaticLibrary' in 'Build'", "build-addlibrary"),
            ("no field named 'args' in struct 'Build'", "build-args"),
            ("struct 'bit_set.Integer(8)' has no member named 'initEmpty'", "bitset"),
            ("invalid builtin function: '@cImport'", "cimport"),
            ("root source file struct 'Thread' has no member named 'Condition'", "thread-condition"),
            ("no field named 'env_map' in struct 'Build.Graph'", "build-environ"),
            ("expected block or expression, found '|'", "errdefer"),
            ("root source file struct 'fmt' has no member named 'allocPrintZ'", "fmt-nomes"),
            ("root source file struct 'fmt' has no member named 'FormatOptions'", "format"),
            ("root source file struct 'fs' has no member named 'openFileAbsolute'", "fs-absolute"),
            ("no field or member function named 'linkLibC' in 'Build.Step.Compile'", "build-link"),
            ("root source file struct 'mem' has no member named 'copy'", "mem-copy"),
            ("root source file struct 'mem' has no member named 'split'", "mem-split"),
            ("root source file struct 'mem' has no member named 'trimLeft'", "mem-trim"),
            ("union 'lang.CallingConvention' has no member named 'C'", "minusculas"),
            ("field bit width does not match earlier field", "packed-union"),
            ("struct 'priority_queue.PriorityQueue(u8,void,(function 'lt'))' has no member named 'init'", "pqueue"),
            ("root source file struct 'std' has no member named 'rand'", "rand"),
            ("root source file struct 'crypto' has no member named 'random'", "random-io"),
            ("no field named 'Struct' in union 'lang.Type'", "type-info"),
            ("root source file struct 'fmt' has no member named 'fmtIntSizeBin'", "fmt-tamanho-duracao"),
            ("type 'void' does not support array initialization syntax", "void"),
            ("invalid builtin function: '@intToEnum'", "builtins-renomeados"),
            ("extra capture in for loop", "for-indice"),
            ("root source file struct 'sort' has no member named 'sort'", "mem-sort"),
            ("root source file struct 'json' has no member named 'parse'", "json-parse"),
            ("root source file struct 'os' has no member named 'exit'", "process-exit"),
            ("root source file struct 'ascii' has no member named 'isAlNum'", "ascii-nomes"),
            ("root source file struct 'math' has no member named 'absCast'", "math-abs"),
            ("root source file struct 'atomic' has no member named 'Atomic'", "atomic-value"),
            ("no field or member function named 'makeDir' in 'Io.Dir'", "dir-metodos"),
            ("no field or member function named 'readByte' in 'Io.Reader'", "reader-writer-metodos"),
            ("struct 'math' has no member named 'max'", "math-builtins"),
            ("struct 'mem' has no member named 'set'", "mem-set"),
            ("struct 'mem' has no member named 'readIntBig'", "mem-int-endian"),
            ("struct 'std' has no member named 'ComptimeStringMap'", "static-string-map"),
            ("struct 'Thread' has no member named 'RwLock'", "thread-sync"),
            ("struct 'posix' has no member named 'write'", "posix-arquivos"),
            ("struct 'std' has no member named 'fifo'", "deque"),
            ("struct 'compress' has no member named 'gzip'", "compress-flate"),
            ("struct 'heap.memory_pool.Extra(u8,.{ .alignment = null, .growable = true })' has no member named 'init'", "memory-pool"),
            ("expected type 'lang.assembly.Clobbers__struct_32', found '*const [6:0]u8'", "asm-clobbers"),
            ("variable of type 'fn () void' must be const or comptime", "fn-ponteiro"),
            ("struct 'meta' has no member named 'tagName'", "meta-nomes"),
            ("struct 'crypto' has no member named 'utils'", "crypto-timing"),
            ("no field named 'path' in union 'Build.LazyPath'", "build-lazy-path"),
        ];
        let com_trigger = CARDS.iter().filter(|c| !c.triggers.is_empty()).count();
        assert_eq!(casos.len(), com_trigger);
        for (msg, id) in casos {
            let cards = matching_cards(&[diag(msg)]);
            assert!(
                cards.iter().any(|c| c.id == id),
                "mensagem não casa a ficha {id}: {msg}"
            );
        }
        // Triggers irmãos das fichas existentes e novas.
        for (msg, id) in [
            ("no field or member function named 'readToEndAlloc' in 'Io.File'", "fs-file-read"),
            ("no field or member function named 'writeAll' in 'Io.File'", "fs-file-write"),
            ("no field or member function named 'print' in 'Io.File.Writer'", "fs-file-write"),
            ("no field or member function named 'takeByte' in 'Io.File.Reader'", "reader-writer-metodos"),
            ("root source file struct 'posix' has no member named 'exit'", "process-exit"),
            ("root source file struct 'posix' has no member named 'nanosleep'", "thread-sleep"),
            ("root source file struct 'time' has no member named 'Instant'", "time-timer"),
            ("root source file struct 'process' has no member named 'hasEnvVar'", "process-env"),
            ("root source file struct 'fmt' has no member named 'format'", "fmt-nomes"),
            ("invalid builtin function: '@fabs'", "math-abs"),
            ("no field named 'Debug' in enum 'lang.Optimize'", "minusculas"),
            ("no field named 'Little' in enum 'lang.Endian'", "minusculas"),
            ("no field or member function named 'spawnAndWait' in 'process.Child'", "child-spawn"),
            ("root source file struct 'time' has no member named 'sleep'", "thread-sleep"),
            ("root source file struct 'time' has no member named 'nanoTimestamp'", "time-timestamp"),
            ("root source file struct 'posix' has no member named 'getenv'", "process-env"),
            ("root source file struct 'process' has no member named 'getEnvMap'", "process-env"),
            ("root source file struct 'process' has no member named 'args'", "process-args"),
            ("root source file struct 'std' has no member named 'ChildProcess'", "child-spawn"),
            ("root source file struct 'json' has no member named 'stringify'", "json-stringify"),
            ("no field or member function named 'addSharedLibrary' in 'Build'", "build-addlibrary"),
            ("no field or member function named 'linkSystemLibrary' in 'Build.Step.Compile'", "build-link"),
            ("no field or member function named 'addIncludePath' in 'Build.Step.Compile'", "build-link"),
            ("no field or member function named 'addCSourceFile' in 'Build.Step.Compile'", "build-link"),
            ("no field or member function named 'addObjectFile' in 'Build.Step.Compile'", "build-link"),
            ("root source file struct 'mem' has no member named 'tokenize'", "mem-split"),
            ("root source file struct 'mem' has no member named 'trimRight'", "mem-trim"),
            ("root source file struct 'fmt' has no member named 'formatIntBuf'", "fmt-nomes"),
            ("root source file struct 'fmt' has no member named 'fmtSliceHexLower'", "fmt-nomes"),
            ("invalid format string 'D' for type 'u64'", "fmt-tamanho-duracao"),
            ("root source file struct 'fs' has no member named 'selfExePath'", "fs-absolute"),
            ("struct 'bit_set.Integer(8)' has no member named 'initFull'", "bitset"),
            ("enum 'lang.AtomicOrder' has no member named 'Monotonic'", "minusculas"),
        ] {
            let cards = matching_cards(&[diag(msg)]);
            assert!(
                cards.iter().any(|c| c.id == id),
                "trigger irmão não casa {id}: {msg}"
            );
        }
    }

    #[test]
    fn erro_sem_relacao_nao_traz_ficha() {
        assert!(matching_cards(&[]).is_empty());
        assert!(matching_cards(&[diag("expected ';', found '}'")]).is_empty());
        assert!(matching_cards(&[diag("use of undeclared identifier 'foo'")]).is_empty());
        // Erro genérico de sintaxe (caso do usingnamespace, fora das fichas).
        assert!(matching_cards(&[diag("expected ',' after field")]).is_empty());
    }

    #[test]
    fn erro_sem_trigger_acha_a_ficha_pelo_contexto() {
        let ids = |d: crate::diagnostics::Diagnostic| -> Vec<&str> {
            matching_cards(&[d]).iter().map(|c| c.id).collect()
        };
        let com_nota = |msg: &str, nota: &str| {
            let mut d = diag(msg);
            d.notes.push(crate::diagnostics::Note {
                file: nota.into(), line: 1, column: 1, message: "declared here".into(),
            });
            d
        };
        let msg = "root source file struct 'fs' has no member named 'File'";
        assert_eq!(ids(com_nota(msg, "/tc/lib/std/fs.zig")), ["fs-file-read"]);
        // `fs.zig` do próprio projeto não é a std.
        assert!(ids(com_nota(msg, "/proj/src/fs.zig")).is_empty());

        let msg = "member function expected 2 argument(s), found 1";
        assert_eq!(ids(com_nota(msg, "/tc/lib/std/array_list.zig")), ["arraylist"]);
        assert!(ids(com_nota(msg, "/proj/src/lista.zig")).is_empty());
        let msg = "member function expected 2 argument(s), found 3";
        assert!(ids(com_nota(msg, "/tc/lib/std/array_list.zig")).is_empty());

        // Erro genérico de sintaxe: vale a linha apontada, só ela.
        let file = std::env::temp_dir().join(format!("anvil-ctx-{}.zig", std::process::id()));
        std::fs::write(&file, "const A = struct {};\nusingnamespace A;\nfn f() void\n").unwrap();
        assert_eq!(ids(diag("@intCast must have a known result type")), ["cast"]);
        // Mesma mensagem, builtins diferentes: decide o código da linha.
        let aridade = std::env::temp_dir().join(format!("anvil-ctx-b-{}.zig", std::process::id()));
        std::fs::write(&aridade, "const a = @intCast(u8, x);\nconst b = @splat(4, x);\nconst c = @sizeOf(x, y);\n").unwrap();
        for (line, ficha) in [(1, vec!["cast"]), (2, vec!["builtins-argumentos"]), (3, vec![])] {
            let mut d = diag("expected 1 argument, found 2");
            (d.file, d.line) = (aridade.display().to_string(), line);
            assert_eq!(ids(d), ficha, "linha {line}");
        }
        let _ = std::fs::remove_file(&aridade);
        let na_linha = |line: u32| {
            let mut d = diag("expected ',' after field");
            (d.file, d.line) = (file.display().to_string(), line);
            ids(d)
        };
        assert_eq!(na_linha(2), ["usingnamespace"]);
        assert!(na_linha(3).is_empty());
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn fichas_unicas_e_na_ordem_de_cards() {
        let diags = [
            diag("struct 'Thread' has no member named 'sleep'"),
            diag("struct 'fs' has no member named 'cwd'"),
            diag("struct 'fs' has no member named 'cwd'"),
        ];
        let ids: Vec<&str> = matching_cards(&diags).iter().map(|c| c.id).collect();
        assert_eq!(ids[0], "fs-cwd");
        assert!(ids.contains(&"thread-sleep"));
        assert_eq!(ids.iter().filter(|&&id| id == "fs-cwd").count(), 1);
    }

    #[test]
    fn indice_de_fichas_tem_uma_linha_por_ficha_e_cabe_em_12k() {
        let index = format_index();
        let len = index.chars().count();
        assert!(len < 12_000, "índice grande demais: {len} chars");
        assert!(index.contains("zig_cards"), "falta instrução no fim: {index}");
        let card_lines: Vec<&str> = index
            .lines()
            .take_while(|l| !l.is_empty())
            .collect();
        assert_eq!(card_lines.len(), CARDS.len());
        for (line, card) in card_lines.iter().zip(CARDS.iter()) {
            let prefix = format!("{}: ", card.id);
            let exp = line
                .strip_prefix(&prefix)
                .unwrap_or_else(|| panic!("linha fora do formato: {line}"));
            assert!(
                exp.chars().count() <= INDEX_EXPLANATION_MAX_CHARS,
                "explicação longa em {}: {}",
                card.id,
                exp.chars().count()
            );
        }
    }

    #[test]
    fn filter_cards_traz_id_exato_busca_sem_caixa_limita_em_8_e_avisa_vazio() {
        // Id exato traz só aquela ficha (mesmo que "void" apareça em outros before).
        let exata = filter_cards("VOID");
        assert_eq!(exata.len(), 1);
        assert_eq!(exata[0].id, "void");

        // Busca na explicação e no before, sem diferenciar maiúsculas.
        let by_before = filter_cards("page_size");
        assert!(by_before.iter().any(|c| c.id == "heap-page-size"));
        let by_exp = filter_cards("TEMPO DE COMPILAÇÃO");
        assert!(by_exp.iter().any(|c| c.id == "heap-page-size"));

        // Mais de 8 resultados: limita em 8 e diz quantas ficaram de fora.
        let many = format_filtered("std", false).unwrap();
        let (json_line, note_line) = many
            .split_once('\n')
            .expect("esperava linha com contagem de omitidas");
        let parsed: serde_json::Value = serde_json::from_str(json_line).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), MAX_FILTERED_CARDS);
        let expected_omitted = filter_cards("std").len() - MAX_FILTERED_CARDS;
        assert!(
            note_line.contains(&expected_omitted.to_string()),
            "nota sem contagem ({expected_omitted}): {note_line}"
        );

        // Nada encontrado: mensagem clara, sem erro.
        let none = format_filtered("termo-inexistente-anvil", false).unwrap();
        assert!(none.contains("Nenhuma ficha encontrada"), "{none}");
    }

    /// Chamadas que as fichas e as instruções do MCP citam só no texto, sem
    /// aparecer no código "agora": nada mais garante que elas existem.
    const CHAMADAS_CITADAS: &str = r#"const std = @import("std");
fn f() void {}
pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const gpa = init.gpa;
    var b: [64]u8 = undefined;
    const dir = std.Io.Dir.cwd();

    const file = try dir.openFile(io, "a", .{});
    defer file.close(io);
    _ = try file.readStreaming(io, &.{&b});
    _ = try file.readPositionalAll(io, &b, 0);
    _ = try file.length(io);
    try file.setLength(io, 1);
    try file.writeStreamingAll(io, "x");
    try file.writePositionalAll(io, "x", 0);
    var fr = file.reader(io, &b);
    try fr.seekTo(0);
    gpa.free(try fr.interface.allocRemaining(gpa, .limited(9)));

    try dir.createDirPath(io, "a/b");
    var sub = try dir.createDirPathOpen(io, "a/b", .{});
    sub.close(io);
    sub = try dir.openDir(io, "a", .{ .iterate = true });
    _ = try dir.realPathFile(io, ".", &b);
    gpa.free(try dir.readFileAlloc(io, "a", gpa, .limited(9)));

    const r = &fr.interface;
    _ = try r.takeDelimiterExclusive('a');
    _ = try r.takeDelimiterInclusive('a');
    _ = try r.takeByte();
    _ = try r.takeInt(u16, .little);
    try r.readSliceAll(&b);
    _ = try r.readSliceShort(&b);
    try r.discardAll(1);
    var w: std.Io.Writer = .fixed(&b);
    try w.splatByteAll('x', 3);

    const agora: std.Io.Timestamp = .now(io, .real);
    _ = agora.toSeconds() + agora.toMilliseconds();
    try std.Io.sleep(io, .fromSeconds(0), .awake);
    var child = try std.process.spawn(io, .{ .argv = &.{"true"} });
    child.kill(io);
    gpa.free(try std.process.currentPathAlloc(io, gpa));
    _ = try std.process.executablePath(io, &b);
    _ = try init.minimal.args.toSlice(init.arena.allocator());
    var g: std.Io.Group = .init;
    g.async(io, f, .{});
    try g.await(io);
    gpa.free(try gpa.printSentinel("{d}", .{1}, 0));
    _ = std.fmt.printInt(&b, 10, 10, .lower, .{});
    const src: std.Random.IoSource = .{ .io = io };
    _ = src.interface().int(u8);
    std.mem.sortUnstable(u8, &b, {}, std.sort.desc(u8));
    std.mem.copyBackwards(u8, b[1..], b[0..9]);
}
"#;

    #[test]
    fn chamadas_citadas_nos_textos_compilam() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let zig = root.join("toolchain/zig-0.17.1/zig");
        if !zig.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("anvil-citadas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.zig"), CHAMADAS_CITADAS).unwrap();
        let args = ["build-exe", "t.zig", "--color", "off", "-fno-emit-bin", "--cache-dir", "c"];
        let gcache = root.join("target/anvil-cards-cache");
        let (ok, stderr) = run_zig(&zig, &args.map(String::from), &dir, &gcache).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ok, "{stderr}");
    }

    /// Compila os dois lados de cada ficha com o Zig instalado: o "antes"
    /// precisa falhar (com erro que casa um trigger) e o "agora" compilar.
    /// Roda em paralelo, no máximo 4 fichas ao mesmo tempo (R8). Pula
    /// silenciosamente se a toolchain real não estiver disponível.
    #[test]
    fn dois_lados_de_cada_ficha_com_o_zig_instalado() {
        let root = crate::toolchain::test_home();
        let zig = root.join("zig-0.17.1/zig");
        if !zig.is_file() {
            return;
        }
        let tc = Toolchain {
            root: root.clone(),
            zig,
            zls: root.join("zls-0.17.1/zls"),
        };
        let gcache = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("anvil-cards-cache");
        std::fs::create_dir_all(&gcache).unwrap();
        let problems = std::sync::Mutex::new(Vec::<String>::new());
        let cards: &'static [Card] = CARDS;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let tc = &tc;
        let gcache = &gcache;
        let problems_ref = &problems;
        let next_ref = &next;
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(move || loop {
                    let i = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= cards.len() {
                        break;
                    }
                    let card = &cards[i];
                    match check_card(tc, card, gcache) {
                        Ok(check) => {
                            for p in check.problems() {
                                problems_ref.lock().unwrap().push(format!("{}: {p}", card.id));
                            }
                        }
                        Err(e) => problems_ref.lock().unwrap().push(format!("{}: {e}", card.id)),
                    }
                });
            }
        });
        let problems = problems.into_inner().unwrap();
        assert!(
            problems.is_empty(),
            "fichas reprovadas:\n{}",
            problems.join("\n")
        );
    }
}
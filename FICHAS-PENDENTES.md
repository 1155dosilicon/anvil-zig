# Fichas pendentes

Candidatas a ficha que **não entraram** em `src/cards.rs` porque não passaram
na verificação obrigatória: o trecho antigo precisa falhar ao compilar e o
trecho novo precisa compilar no Zig instalado (0.17.1). Sondagem feita com
`zig build-exe`/`zig build` reais, em paralelo (máx. 4), em 2026-12-19.

## Reprovadas porque o trecho antigo ainda compila

Estas APIs continuam existindo no Zig 0.17.1 (algumas como alias deprecated);
não há quebra para documentar com uma ficha "antes -> agora".

### fmt-allocprint

- Antes: `std.fmt.allocPrint(gpa, "{d}", .{42})` — **compila** em 0.17.1.
- Depois proposto: `init.gpa.print("{d}", .{42})`.
- Motivo da exclusão: `std.fmt.allocPrint` não foi removido; a mudança é de
  estilo, não de quebra. (A remoção do Writergate atingiu `std.json.stringifyAlloc`,
  que tem ficha própria: `json-stringify`.)

### arraylist-getlast

- Antes: `list.getLast()` — **compila** em 0.17.1.
- Depois proposto: `list.last().?`.
- Motivo da exclusão: `getLast` continua disponível; não há erro para casar.

### hashmap-init

- Antes: `std.AutoHashMap(u32, u32).init(gpa)` — **compila** em 0.17.1
  (`AutoHashMap` segue como wrapper managed).
- Depois proposto: `std.AutoHashMapUnmanaged` com `.empty` + alocador por operação.
- Motivo da exclusão: a forma managed não quebrou. A quebra real dos mapas de
  array (`std.StringArrayHashMap` removido) está na ficha `array-hash-map`.

### mem-indexof

- Antes: `std.mem.indexOf(u8, "abc", "b")` — **compila** em 0.17.1
  (`indexOf*` virou alias deprecated de `find*`).
- Depois proposto: `std.mem.find(u8, "abc", "b")`.
- Motivo da exclusão: alias ainda compila; sem erro, sem ficha. A renomeação
  que de fato quebra (`std.ascii.indexOfIgnoreCase` removido) está na ficha
  `ascii-find`.

## Reprovada por trigger inseguro

### usingnamespace

- Antes: `const B = struct { usingnamespace A; };` — falha, como esperado
  (`usingnamespace` foi removido).
- Depois: `const B = struct { pub const x = A.x; };` — compila.
- Erro observado: `expected ',' after field`.
- Motivo da exclusão: a mensagem é genérica demais — qualquer erro de sintaxe
  em struct produziria o mesmo texto, e a ficha seria anexada a diagnósticos
  sem relação com `usingnamespace`. Um trigger seguro exigiria contexto do
  arquivo/linha que o casamento por subcadeia não oferece. Fica pendente até
  haver um mecanismo de trigger mais preciso (ex.: casar também o trecho da
  linha apontada pelo diagnóstico).
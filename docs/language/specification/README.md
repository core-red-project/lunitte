# Lunitte Language Specification

The formal definition of **Lunitte**: a hybrid language, declarative for formats
and inspections, imperative for control and mutations.

## 0. Status and Conventions

The specification is three documents, all normative:

| Document | Defines |
|---|---|
| This one | Lexical structure, grammar, types, static and execution semantics |
| [Binary model](../binary-formats/README.md) | `format`, cursors, endianness, codecs |
| [Runtime](../../runtime/README.md) | Resources, hosts, capabilities, traps, limits, executables |

[Diagnostic codes](../../reference/diagnostics.md) and the
[standard library](../../reference/standard-library.md) are reference material:
they list what the three documents require.

* **Conformance.** A program is *valid* when `check` accepts it under these
  documents. A compiler conforms when it rejects every other program and when
  `run` and `build` give a valid program the behaviour described here. The cases
  in [`tests/`](../../../tests/README.md) state expected behaviour; where a case
  and this text disagree, one of them is a bug.
* **What is not specified** (the wording of messages, speed, memory use below
  the limits, and the IR) may change in any version.
* **Versions** of the specification follow the compiler's: see
  [compatibility](../../reference/compatibility.md).
* A source file is UTF-8 and its name ends in `.lun`.

---

## 1. Philosophy and Hybrid Model

Lunitte separates code into two complementary planes:
1. **Declarative Plane (`format`, `inspect`):** Describes *what* a binary resource is (identity, structure, metadata, checksums) and *what* to inspect. The runtime decides the reading strategy (lazy, incremental, cached).
2. **Imperative Plane (`fn`, `let`, `for`, `match`, `defer`):** Controls resource lifecycles, binary cursors, transformations, and capability-scoped mutations.

---

## 2. Tokens and Reserved Words

### Keywords
Reserved everywhere; none of them can be used as a name:

`as`, `covers`, `defer`, `else`, `emit`, `false`, `fn`, `for`, `format`, `if`, `in`, `inspect`, `let`, `match`, `mut`, `repeat`, `return`, `struct`, `true`, `try`, `until`, `using`, `verify`, `void`, `with`.

Words with a meaning only where the grammar expects them, and names elsewhere: `abstract`, `annotation`, `bits`, `break`, `chunk`, `class`, `continue`, `derive`, `enum`, `extends`, `implements`, `impl`, `interface`, `layout`, `meta`, `open`, `protected`, `pub`, `require`, `sig`, `use`, `value`, `via`, `while`.

Type names such as `u8`, `str` or `Offset` are not keywords.

### Literals and Key Operators
* **Integers:** decimal, `0x`, `0o`, and `0b`, with `_` digit separators (`1_000`).
* **Strings:** `"..."`, always UTF-8; supports the escapes below and `\u{…}`.
  An `\xHH` that does not form valid UTF-8 is an error: use `b"..."` for raw bytes.
* **Floats:** digits with a fraction or an exponent (`1.5`, `2e-3`).
* **Identifiers:** ASCII letters, digits, and `_`, not starting with a digit.
* **Comments:** `//` to end of line.
* **Binary literals:** `b"..."` (supports `\xHH`, `\r`, `\n`, `\t`, `\0`, `\\`, `\"` escapes).
* **Binary positioning:** `@<offset>` (e.g., `@0`, `@8`, `@header.e_shoff`).
* **Member/namespace resolution:** `::` (e.g., `File::open`, `cap::read`, `Encoding::Hex`).
* **Ranges / slicing:** `a..b` (exclusive), `a..=b` (inclusive).
* **Error propagation:** `!` in function signatures, `try` in expressions and iterations.
* **`struct` or `class` literal:** `Name { field: value }`. Immediately before a block (the condition of `if` or `while`, the iterable of `for`, the scrutinee of `match`, the `with` clause), `{` opens the block; in those positions, a literal must be parenthesized.

---

## 3. Functions, Capabilities, and Error Handling

### 3.1 Function Signatures
```lunitte
fn name(param: Type, ...) -> ReturnType ! ErrorA, ErrorB
    with cap::read(path), cap::write(path)
{
    ...
}
```
* **`! ErrorA, ErrorB`:** Declares the explicit set of errors that the function may propagate. There are no hidden exceptions.
* **`try expr`:** Evaluates `expr`; if it produces an error listed in the current function's `!` clause, returns immediately, propagating that error to the caller.
* **`for item in try stream`:** Propagates errors raised while advancing the stream's incremental iterator.
* **`with cap::...`:** Declares required capabilities at compile/runtime. A function without `cap::write(...)` cannot open resources in write mode or call functions that require `cap::write`.

### 3.2 `defer` and Explicit Closing
* `defer expr;` runs `expr` when exiting the current scope in LIFO order (both on normal return and on `try` propagation).
* The arguments of `expr` are evaluated when exiting the scope, not when registering the `defer`.
* `defer` may appear as a statement in a block or as the entire body of a `match` arm; in an arm, it runs when leaving that arm.
* Pending `defer`s also run on a trap. If one of them fails, it is aborted and the remaining ones still run; the first trap is reported.
* `defer file.close();` guarantees descriptor/resource release, ignoring close errors.
* When the program needs to observe and handle a close/flush error, it must call `try file.close();` explicitly before leaving the scope.

---

## 4. Formal Guarantees of `inspect`

The expression `inspect <resource> { ... }` produces a typed report and **must satisfy these 6 guarantees**:
1. **Reuse:** Equivalent queries within the same `inspect` block reuse already-computed results.
2. **On-Demand (Lazy):** Only the regions required to resolve the requested fields are read.
3. **Region Caching:** Byte ranges already read during the block may remain cached for the duration of the inspection.
4. **Layer Independence:** Structural validation (`structure`) is never assumed from identity (`identity`), nor vice versa. A `meta` that cannot be computed invalidates neither `identity` nor `structure`, and is never filled with made-up values (see below).
5. **Read-Only:** `inspect` is strictly immutable; it cannot modify the inspected resource.
6. **Consistency Policy:** If the underlying resource changes (size, mtime, or generation) during an `inspect` execution, the runtime must abort the inspection with `IoError::ConcurrentModification` (or operate on a consistent snapshot if provided by the host), preventing identity from one version from being mixed with structure from another.

### 4.1 Forms

| Expression | Result |
|---|---|
| `inspect file using F` | a value of `F`, its `layout` fields and `meta`; `! FormatError, IoError` |
| `inspect file { identity, structure using F, meta using F }` | a report with one layer per clause |

A clause is `path`, `identity`, `structure using F`, `meta using F` or `meta { size }`; anything else is an error. Only `meta` may appear more than once, and no two of its keys may share a name. The resource is a `File`, as an archive entry is.

* A report is an `InspectReport`, whose layers are `path` (`Path`), `identity` (`Identity`), `structure` (`Structure`) and `meta` (`Metadata`). `report.path` is the file's; `report.identity.matches(F)` and `report.identity.sig` come from `identity`; `report.structure.ok` and `report.structure.err` (a `FormatError`) from `structure`. Asking for a layer no clause named stops the program.
* `Metadata` is shown with `emit` or compared. Each key stands on its own: one that cannot be computed is `void`, and so is every key of a `format` the file is not.
* `inspect file using F` yields a value only if every `meta` key can be computed; otherwise it fails with the `FormatError` of the first one.
* `InspectReport` and `Metadata` are types like any other. `Format` cannot be written as a type, nor `Writer` except as `&mut Writer`.

---

## 5. Summary EBNF Grammar

```ebnf
program        := (annotation* "pub"? declaration)*
declaration    := format_decl | fn_decl | struct_decl | class_decl | enum_decl
                | interface_decl | impl_decl | use_decl | annotation_decl
struct_decl    := "struct" IDENT generics? "{" (annotation* IDENT ":" type_expr ","?)* "}"
class_decl     := ("open" | "abstract")? "class" IDENT generics?
                  ("extends" type_expr)? ("implements" types)? "{" member* "}"
member         := annotation* ("pub" | "protected")?
                  ("let" "mut"? IDENT ":" type_expr ";" | ("open" | "abstract")? fn_decl)
enum_decl      := "enum" IDENT generics? "{" (annotation* IDENT ("(" types ")")? ","?)* "}"
interface_decl := "interface" IDENT generics? ("extends" types)? "{" fn_decl* "}"
impl_decl      := "impl" generics? (type_expr "for")? type_expr "{" fn_decl* "}"
use_decl       := "use" path (("as" IDENT)? | "::" "{" item ("," item)* "}") ";"
item           := IDENT ("as" IDENT)?
annotation_decl:= "annotation" IDENT ("(" (ann_param ("," ann_param)*)? ")")? ";"
ann_param      := IDENT ":" type_expr ("=" literal)?
annotation     := "@" IDENT ("(" (ann_arg ("," ann_arg)* ","?)? ")")?
ann_arg        := (IDENT ":")? expr
params         := annotation* IDENT ":" type_expr ("," annotation* IDENT ":" type_expr)*
generics       := "<" IDENT (":" type_expr ("+" type_expr)*)? ("," ...)* ">"
type_expr      := ("&" "mut"?)? type_atom "?"*
type_atom      := "void" | path ("<" types ">")? | "(" types ")" | "[" expr? "]" type_expr
types          := type_expr ("," type_expr)*
path           := IDENT ("::" IDENT)*
format_decl    := "format" IDENT ("extends" IDENT)? "{" format_body "}"
format_body    := (meta_kv | sig_block | layout_block | meta_block | require_block)*
require_block  := "require" "{" expr ("," expr)* ","? "}"
sig_block      := "sig" ("@" expr)? "{" expr ("," expr)* ","? "}"
layout_block   := "layout" ("@" expr)? "{" layout_field* "}"
layout_field   := annotation* "open"? IDENT ("@" expr)? ":" field_spec
                  ("==" expr)? ("derive" expr)? ","?
field_spec     := base_spec ("via" IDENT)?
base_spec      := "value" expr
                | "bits" ("msb" | "lsb")? "{" (IDENT ":" "u" INT ","?)* "}"
                | "match" expr "{" ((expr | "_") "->" field_spec ","?)* "}"
                | "chunk" expr? ("as" IDENT)? "{" field_spec_body "}" ("until" expr)?
                | "repeat" field_spec ("as" IDENT)? "until" (expr | "end")
                | "struct" "{" layout_field* "}"
                | "[" expr "]" field_spec
                | type_expr ("verify" IDENT "{" "covers" ":" expr "}")?

fn_decl        := "fn" IDENT generics? "(" (receiver ","?)? params? ")" ("->" type_expr)?
                  error_spec? cap_spec? (block | ";")
receiver       := "self" | "&" "self" | "&" "mut" "self"
error_spec     := "!" type_expr ("," type_expr)*
cap_spec       := "with" cap_expr ("," cap_expr)*
cap_expr       := "cap" "::" ("read" | "write") "(" expr ")"

block          := "{" stmt* "}"
stmt           := block
                | "let" "mut"? IDENT (":" type_expr)? "=" expr ";"
                | expr "=" expr ";"
                | expr ";"
                | "if" expr block ("else" (block | if_stmt))?
                | "while" expr block
                | "for" IDENT (":" type_expr)? "in" expr block
                | "match" expr "{" arm* "}"
                | "break" ";" | "continue" ";"
                | "return" expr? ";"
                | "emit" expr ";"
                | "defer" expr ";"

expr           := binary            (* precedence in section 6.3 *)
binary         := cast (binary_op cast)*
cast           := prefix ("as" type_expr)*
prefix         := ("try" | "!" | "-" | "~" | "&" "mut"?) prefix
                | "inspect" postfix ("using" IDENT | "{" clause ("," clause)* ","? "}")
                | postfix
postfix        := primary ( "." IDENT
                          | ("::" "<" types ">")? "(" (expr ("," expr)* ","?)? ")"
                          | "[" expr "]" )*
primary        := INT | FLOAT | STRING | BYTES | "true" | "false" | "_"
                | path struct_body?
                | "(" (expr ("," expr)* ","?)? ")"
                | "[" (expr ("," expr)* ","?)? "]"
                | "match" expr "{" arm* "}"
struct_body    := "{" (IDENT (":" expr)? ("," IDENT (":" expr)?)* ","?)? "}"
arm            := expr ("if" expr)? "->" (block | simple_stmt | expr) ","?
simple_stmt    := "return" expr? | "emit" expr | "defer" expr
                | "break" | "continue" | expr "=" expr
clause         := IDENT ("using" IDENT | "{" IDENT ("," IDENT)* ","? "}")?
```

The right side of an arm's `pattern` uses the expression grammar; section 6.4
says which expressions are patterns.

---

## 6. Types and Objects

| Construct | Semantics | Use |
| :--- | :--- | :--- |
| `struct` | Value, no inheritance, predictable layout | Headers, records, dense data |
| `class` | Reference, single inheritance, multiple interfaces | File types, resources, entities |
| `interface` | Contract, with default methods | Cross-cutting capabilities |
| `enum` | Variants with data, exhaustive `match` | Results and alternatives |

* Classes and methods are closed unless marked `open`. `abstract`, `protected`, `super`, and `@override` (mandatory) are supported.
* A `format` is a type. `inspect file using Png` returns `Png ! FormatError, IoError`.
* A `struct` cannot contain itself, not even through `T?` or another `struct`: its size would be infinite. Recursive structures must be `class`es.
* `impl Type { }` adds methods to a `struct`; `impl Interface for Type { }` adapts it.
* Generics: `fn max<T: Ord>(a: T, b: T) -> T`. Optionals: `T?`; there is no implicit `null`.
* A tuple type is written `(A, B)`. Parentheses around a single type group: `[]u8?` is a list of optionals and `([]u8)?` is an optional list.
  * A bound is an interface with its arguments: `X: Show<T>` requires `X` to implement `Show<T>` and may determine `T`. It is checked where a value is created, where the function is called, and in every written type (`Box<u8>?` included).
  * Generic code is compiled once per set of type arguments. It is an error for a chain of calls or values to return to its origin with a larger type (`fn f<T>(x: T) { f([x]); }`).
  * `Eq` is built into the language and cannot be implemented manually: every value supports `==`.
  * `Ord` is `interface Ord { fn compare(&self, other: Self) -> i64; }`. Numbers and `str` implement it out of the box; a custom type can implement it to support `<`, `<=`, `>`, and `>=` according to the sign of `compare`.
  * A method with a `Self` parameter cannot be called on a value of interface type, nor can that interface be used as an argument to its own bound: the concrete type of the other operand is unknown. In a hierarchy, `Self` is the highest class implementing the interface.
  * Type inference is order-independent: untyped literals and `None` take the type determined by the remaining arguments (`pick(1, x)` behaves like `pick(x, 1)`).
* `==` compares content and `===` compares identity. `==` has no depth limit and terminates on cyclic data: two values are equal if no path from either reaches a differing value.
* `emit` does not accept an unhandled result, even nested inside another value.
* Data read by a cursor from a `format` with `meta` has no `meta`: it cannot be stored where the result of `inspect` is stored.
* Signatures are declared; inside a function, types are inferred.
* There are no implicit conversions (`as`). Arithmetic overflow is a trap.
* Modules: one file is one module. See §6.1.

### 6.1 Modules and Visibility
* **Project root:** the nearest ancestor directory containing a `Cosmos.toml` file; without one, the directory of the executed file.
* The manifest may name the project and its entry file; a directory with a manifest can be passed wherever a file is expected (`lunitte run .`):

  ```toml
  [project]
  name = "audio"          # defaults to the directory name
  entry = "src/main.lun"  # defaults to main.lun
  ```
* **Dependencies:** other projects with their own `Cosmos.toml`, in a local folder or a git repository (at most one of `rev`, `tag`, or `branch`):

  ```toml
  [dependencies]
  audio = { path = "../audio" }
  riff = { git = "https://example.com/riff.git", tag = "v1" }
  ```

  The dependency name is the first segment of its modules and is unique across the program: `use audio::Wave;` loads its entry file and `use audio::wav::Wave;` loads its `wav.lun`. Inside a package, `use` is relative to that package and only sees the dependencies it declares. A module and a dependency cannot share the same name.
* `lunitte fetch` downloads missing dependencies and pins each commit in `Cosmos.lock`; `lunitte update` advances them. No other command uses the network. Downloaded packages live in `LUNITTE_HOME` (default `~/.lunitte`), without running hooks or creating symlinks, and a downloaded package cannot depend on a local path outside itself.
* `use audio::wav::Wave;` loads `audio/wav.lun` from the root and brings `Wave` into scope. `use audio::wav::{Wave, Riff};` imports multiple items.
* `use audio::wav;` imports the module: accessed as `wav::parse()`, `wav::Wave`, or `wav::Wave { … }`, and also loads its `impl`s. `use audio::wav as w;` aliases it. Its formats in `using`, `extends`, and `via` are imported by name. `use std::…` is the standard library. Modules may import one another.
* Each module has its own namespace: two files may declare the same name. A name from another module is usable only if imported, and `use a::Header as AliasedHeader;` imports it under a different name.
* `fn`, `format`, `struct`, `class`, `enum`, `interface`, and `annotation` are exported with `pub`; without it, they are private to their module.
* Everything exposed by a `pub` declaration (parameters, return type, errors, fields, and variants) must also be `pub`.
* `struct` fields and `impl` methods without `pub` are visible only in the module that declares them. Methods of `impl Interface for T` have the visibility of the interface.
* `class` members are private unless marked `protected` (subclasses) or `pub`.

### 6.2 Errors and Optionals
* A call to a function with `!` is consumed with `try` or with `match` on `Ok(v)` / `Err(e)`.
* A function fails with `return Err(value)`, of a type listed in its `!` clause.
* A `T?` is constructed with `Some(v)` or `None`; a `T` is accepted wherever `T?` is expected.

### 6.3 Operators

From lowest to highest precedence:

| Operators | Operands |
|---|---|
| `\|\|` | `bool` |
| `&&` | `bool` |
| `==` `!=` `===` `<` `<=` `>` `>=` | depending on type |
| `..` `..=` | integers |
| `\|` | integers of the same type |
| `^` | integers of the same type |
| `&` | integers of the same type |
| `<<` `>>` | integer; shift count may be any integer |
| `+` `-` | numeric of the same type |
| `*` `/` `%` | numeric of the same type |
| `as`, then prefixes `!` `-` `~` `&` `try` | |

* Bitwise operators act at the type's width: `~0` on a `u8` is 255.
* `<<` discards shifted-out bits; it does not overflow.
* `>>` preserves the sign on signed types.
* Shifting by at least the bit width of the type, or by a negative amount, is a trap.
* `<<` and `>>` are written with no space between the two symbols.
* Inside a `format`, the same operators apply; arithmetic there is 128-bit and a `<<` that drops bits invalidates the value.

### 6.4 Control Flow
* `if`/`else`, `while`, `for … in`, `break`, `continue`, and exhaustive `match`.
* An untyped integer literal defaults to `i64` once bound to a name (`let`, a `for` variable, or a pattern binding). In a range, a typed endpoint determines the type of both ends; `for i: u64 in 0..n` types the literals as `u64`.
* Every expression in a valid program has a type. If nothing determines it (`emit None;`, `emit [];`), it must be annotated.

`match` executes the first arm whose pattern matches the value and whose guard, if present (`pattern if condition -> …`), holds. It must be exhaustive; an arm with a guard covers nothing for exhaustiveness, and an unreachable arm produces a warning.

`match` is also an expression. Each arm then yields a value of the same type, or exits via `return`, `break`, or `continue`.

```text
let size = match shape {
    Dot -> 0,
    Box(w, h) if w == h -> w * w,
    Box(w, h) -> w * h,
};
```

| Pattern | Matches |
|---|---|
| `_` | any value |
| `name` | any value, binding it to `name` |
| `10`, `-1`, `true`, `"a"`, `b"a"` | that exact value |
| `0..10`, `-5..=5` | integers in the range |
| `A \| 3..=5` | any matching alternative; cannot bind names |
| `Variant(p, …)`, `Enum::Variant` | that variant, if its payload matches |
| `Some(p)`, `None`, `Ok(p)`, `Err(p)` | optionals and results |
| `(p, q)` | a tuple |

Ranges that together cover an entire integer type of up to 64 bits are sufficient: `_` is not required. On an `enum`, optional, or result, a capitalized name that is not a variant is an error rather than a catch-all pattern.

### 6.5 Capabilities Across Calls
* Calling a function that declares `with cap::read(p)` requires the caller to declare the capability on the argument passed as `p`.
* The root identifier of a capability cannot be reassigned or shadowed.
* An overriding or implementing method cannot require capabilities that the original does not require.
* `File::open` with any mode other than literally `OpenMode::ReadOnly` also requires `cap::write`.

### 6.6 Mutability
* `let` grants read-only access: assigning fields or calling `&mut self` methods requires `let mut`, a `&mut` reference, or a `let mut` field.
* Assigning to a `&mut` reference of an integer, float, `bool`, `str`, or `[]u8` writes through to the referent: with `p: &mut u32`, `p = 7;` updates the original. Assigning `&mut x` rebinds it to point elsewhere.
* `&mut data[i]` on `[]u8` refers to that byte.
* `list.push(value)` appends to a mutable `[]T` or `[]u8`.
* A list of integers of at most 64 bits, `[]u8` included, answers `sum()` (a `u64`, or an `i64` for signed elements; a sum that does not fit stops the program, as `+` does), `count(value)` (how many elements are `value`, a `usize`) and `find(value)` (the position of the first one, a `usize?`). `count()` with no argument is `len()`.

### 6.7 Byte Order in Code
* Code types do not carry byte order (`u16`). Only `format` types and `cursor.read::<u16be>()` / `peek` carry endianness.
* `cursor.read` and `peek` accept a primitive, a `format`, or `[n]T` of either, with `n` computed at runtime (`read::<[count]u16le>()`). Offsets declared by a `format` read this way are relative to the cursor's position.

[`examples/audit.lun`](../../../examples/audit.lun) shows these together, and [`examples/tour.lun`](../../../examples/tour.lun) the rest of the language.

## 7. Annotations and `@`

Position determines the meaning of `@`:

* **Before** a declaration, field, variant, or parameter: annotation (`@test`, `@endian(little)`).
* **After** `layout`, `sig`, or a field name: offset (`layout @8`).

Users may declare custom annotations (`annotation`) and query them via reflection. Arguments are passed positionally, then by name; parameters with default values may be omitted. Each annotation may appear at most once per site.

```text
annotation column(title: str, width: u32 = 8);

struct Size {
    @column("Width") width: u32,
    @column("Height", width: 10) height: u32,
}
```

Built-in compiler annotations:

| Annotation | Target | Effect |
|---|---|---|
| `@lazy` | `[n]u8` field in a `layout` | Its bytes stay in the file: exposed as a `Binary`. |
| `@override` | method | Mandatory when overriding an inherited method. |
| `@test`, `@test(args: [..])` | function | Executed by `lunitte test`. |
| `@deprecated("reason")` | declaration, field, variant, or method | Usage emits a warning, unless called from something also deprecated. |
| `@endian(little\|big)` | `format` | Default byte order for unsuffixed types in its `layout`. |
| `@target(field, variant)` | `annotation` | Restricts where it may be placed; without it, allowed anywhere. |
| `@inherited` | `annotation` | A subclass without its own inherits the nearest base's annotation. |

Valid `@target` kinds are `annotation`, `class`, `enum`, `field`, `format`, `function`, `interface`, `method`, `param`, `struct`, and `variant`.

An argument is a literal (integer, signed if the type allows, `bool`, or `str`) or a list of them for a `[]T` parameter: `@tags(["a", "b"])`. A `type` parameter takes a declared type name, checks that it exists, and reads as `str`: `annotation versioned(previous: type);`. A parameter whose type is another annotation accepts an annotation: `@field(limit: @range(min: 1))`, also inside a list.

`lunitte test <file>` compiles the linked program once and runs each `@test` in its own VM; with `--native`, it compiles a single executable and runs each test in a separate process. In both modes, a failing test does not stop the others.

A test that reads or writes files lists them in the annotation and receives them like `main`, with the capabilities it declares:

```text
@test(args: ["fixtures/tiny.png"])
fn reads_the_header(args: []Path) -> void ! IoError
    with cap::read(args[0])
{ … }
```

Paths are relative to the file declaring the test and cannot escape its directory: no `..`, no absolute paths, and no symlinks escaping it (checked before running the test).

### 7.1 Reflection

Annotation arguments are known at compile time. `on` and `members` resolve at compile time; `of` queries a value's runtime class, and the compiled program only retains annotations queried this way. A declaration `annotation since(version: u32);` is also a type, with its parameters as public fields.

| Call | Result |
|---|---|
| `since::on(User)` | `since?`: the annotation on the declaration. |
| `since::on(User, "name")` | `since?`: the annotation on a member. |
| `since::members(User)` | `[](str, since)`: all annotated members. |
| `since::of(value)` | `since?`: the annotation on `value`'s runtime type. |

`User` is a `struct`, `class`, `enum`, `interface`, `format`, or function. Members include fields, variants, function parameters, and methods, including inherited ones (first) and those from `impl`s; a subclass redeclaration replaces the inherited one.

---

## 8. Execution Semantics

* **Entry.** A program starts at `main` of the file given (or the project's
  `entry`). See [the runtime](../../runtime/README.md) §6.
* **Order of evaluation.** Operands, arguments, and the elements of a literal
  are evaluated left to right, in the order written, a `struct` literal's fields
  included. In an assignment the value is evaluated before the place it is
  stored in. `&&` and `||` evaluate their right operand only when it decides the
  result.
* **Statements** run in order. `emit` writes one value and a newline to standard
  output.
* **Leaving a scope** runs its `defer`s, last registered first (§3.2).
* **Ending.** A program ends when `main` returns (exit code 0), when an error
  escapes `main` (1), or on a trap or a limit (2).

---

*Last updated: 2026-12-31*

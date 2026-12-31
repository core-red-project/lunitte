# Diagnostic codes

A code names one rule. It is written at the place that reports it, and it keeps
its meaning between versions: a rule that goes away leaves its code unused.

---

```text
error[E1004]: undefined identifier `nope`
  --> main.lun:4:10
   |
 4 |     emit nope;
   |          ^^^^
```

`E` is an error and `W` a warning. `note:` states a fact and `help:` what to do.
`…` below stands for what the program wrote.

## Tokens

| Code | Says |
|---|---|
| `E0001` | a string must be UTF-8: use `b"…"` for raw bytes |
| `E0002` | unterminated string literal |
| `E0003` | a `\u{…}` escape is not written as one |
| `E0004` | a `\u{…}` escape names no character |
| `E0005` | invalid integer literal `…` |
| `E0007` | unterminated byte string literal |
| `E0008` | unterminated escape sequence |
| `E0009` | incomplete hex escape |
| `E0010` | invalid hex escape |
| `E0011` | unknown escape `\…` |
| `E0012` | unexpected EOF |
| `E0013` | a character that cannot start a token |
| `E0014` | formatting would change the program |

## Syntax

| Code | Says |
|---|---|
| `E0101` | this nests too deeply |
| `E0102` | expected …, found … |
| `E0103` | expected `…` |
| `E0104` | expected a name, found … |
| `E0105` | expected string literal |
| `E0106` | expected an expression, found … |
| `E0107` | expected `@endian(little)` or `(big)` |
| `E0108` | unknown format property `…` |
| `E0109` | expected `u1`..`u64`, found `…` |
| `E0110` | `bits` must add up to a whole number of bytes, at most 64 bits (got …) |
| `E0111` | a chunk only declares `data` and `crc`, found `…` |
| `E0112` | `open` and `abstract` apply to classes |
| `E0113` | `protected` applies to members |
| `E0114` | `pub` applies to declarations |
| `E0115` | an annotation needs a declaration |
| `E0116` | expected a declaration, found … |
| `E0117` | expected bit count … |

## Modules and projects

| Code | Says |
|---|---|
| `E0201` | a `format` cannot extend another as written |
| `E0202` | a module cannot be read or imported |
| `E0203` | the modules cannot be put together |
| `E0204` | a `use` names something that is missing, private or already taken |
| `E0205` | a name of a module cannot be resolved |
| `E0206` | `…` is private and part of a `pub` signature |
| `E0207` | the project cannot be opened: `lunitte.toml` or a dependency |

## Declarations

| Code | Says |
|---|---|
| `E0301` | the type of an expression here cannot be told: annotate it |
| `E0302` | generic code would be compiled without end: it comes back to itself with a larger type |
| `E0303` | a function needs a body |
| `E0304` | `…` has no body |
| `E0305` | the standard library does not parse (a fault of `lunitte`) |
| `E0307` | a type with this name already exists |
| `E0308` | the … `…` is declared twice |
| `E0309` | `…` cannot be written as a type |
| `E0310` | takes … type arguments, got … |
| `E0311` | bound `…` is not an interface |
| `E0312` | error type `…` must be an enum |
| `E0313` | expected `cap::read(x)` or `cap::write(x)` |
| `E0314` | duplicate method `…` |
| `E0315` | duplicate annotation |
| `E0316` | duplicate variant |
| `E0317` | only `std` can be imported here |
| `E0318` | methods cannot be added to this type |
| `E0319` | duplicate field `…` |
| `E0320` | inheritance cycle |
| `E0321` | `…` is not an `open` class |
| `E0322` | `…` is built in and cannot be implemented |
| `E0323` | `…` is not an interface |
| `E0324` | a `struct` cannot contain itself |
| `E0325` | field `…` is already inherited |
| `E0326` | `…` needs `@override` |
| `E0327` | `…` is not `open` in the base |
| `E0328` | `…` does not match the base signature |
| `E0329` | `…` overrides nothing |
| `E0330` | abstract `…` needs an abstract class and no body |
| `E0331` | `…` does not match `…::…` |
| `E0332` | missing `…::…` |

## Annotations

| Code | Says |
|---|---|
| `E0401` | `@…` is written twice |
| `E0402` | `@…` is not valid here |
| `E0403` | unknown annotation `@…` |
| `E0404` | `@…` cannot annotate a … |
| `E0405` | wrong arguments for `@…` |
| `E0406` | `…` is not a type |
| `E0407` | wrong default for `…` |
| `E0408` | write `@test` or `@test(args: ["file", ..])` |
| `E0409` | the files of a test are named in quotes, relative and without `..` |
| `E0410` | a test takes `args: []Path` exactly when `@test` names them |
| `E0411` | `@target` is written twice |
| `E0412` | `@target` takes some of … |
| `E0413` | a type argument does not meet the bound of its parameter |

## Types and expressions

| Code | Says |
|---|---|
| `E0501` | not every path returns a value |
| `E0503` | `…` is a capability target and cannot be rebound |
| `E0504` | a type written in a body does not meet a bound |
| `E0505` | a length is an integer, not `…` |
| `E0506` | a cursor reads primitives, `format`s, and `[n]` of them |
| `E0507` | `…` needs a byte order: `…le` or `…be` |
| `E0508` | `…` has no field `…` |
| `E0509` | `_` is only a pattern |
| `E0510` | an annotation is only an argument of another |
| `E0511` | `try` on `…`, which cannot fail |
| `E0512` | cannot cast `…` to `…` |
| `E0513` | `……` does not fit in `…` |
| `E0514` | unknown value `…` |
| `E0515` | `~` needs an integer, not `…` |
| `E0516` | cannot negate `…` |
| `E0517` | `&mut` needs a variable, field, or element |
| `E0518` | cannot shift `…` by `…` |
| `E0519` | operator … cannot combine `…` and `…` |
| `E0520` | a value that cannot be indexed |
| `E0521` | index must be an integer, found `…` |
| `E0522` | a range is over integers, not `…` |
| `E0523` | `…` does not implement `…` |
| `E0524` | `…` cannot be built with `{ }` |
| `E0525` | `…` is abstract |
| `E0526` | `…` has no field `…` |
| `E0527` | field `…` is set twice |
| `E0528` | missing field `…` of `…` |
| `E0529` | `…` takes … arguments, got … |
| `E0530` | `…` takes fewer type arguments |
| `E0531` | cannot infer `…` for `…` |
| `E0532` | this expression cannot be called |
| `E0533` | `…` is only valid after `return` or in `match` |
| `E0534` | `…` takes … values |
| `E0535` | `super` needs a base class |
| `E0536` | `push` needs a `mut` list |
| `E0537` | `…` takes a `Self`: it cannot be called on a `…` value |
| `E0538` | `…` has no method `…` |
| `E0539` | `super.…` is abstract |
| `E0540` | what a cursor reads has no `meta`: it cannot be held with what `inspect` gives |
| `E0541` | expected `…`, found `…`… |
| `E0542` | a value that can fail is bound without handling the failure |
| `E0543` | `…` needs a type annotation |
| `E0544` | cannot assign to this expression |
| `E0545` | `…` is a capability target and cannot change |
| `E0546` | unhandled error from `…` |
| `E0547` | cannot emit `…` |
| `E0548` | `break` and `continue` only work inside a loop |
| `E0549` | `…` is not in the `!` list of this function |
| `E0550` | reading a stream can fail: iterate with `for … in try` |
| `E0551` | cannot iterate over `…` |
| `E0552` | `try` can raise `…`, which is not in the `!` list |
| `E0553` | `….…` is not visible here |

## Patterns

| Code | Says |
|---|---|
| `E0601` | `…` holds … values |
| `E0602` | `…` has no variant `…` |
| `E0603` | `…` is bound twice in one pattern |
| `E0604` | pattern does not match `…` |
| `E0605` | a range pattern takes two integer literals |
| `E0606` | this range holds no value |
| `E0607` | the alternatives of `\|` cannot bind names |
| `E0608` | each arm of a `match` used as a value gives one, or leaves |
| `E0609` | `match` on `…` does not cover every case |

## Formats

| Code | Says |
|---|---|
| `E0701` | two keys of `meta` are named `…` |
| `E0702` | `@lazy` needs a `[n]u8` field, not `…` |
| `E0703` | a `format` cannot use this kind of expression |

## Reports and reflection

| Code | Says |
|---|---|
| `E0801` | `inspect` has no such clause |
| `E0802` | `…` is asked for twice |
| `E0803` | two keys of `meta` are named `…` |
| `E0804` | `…::…` takes a declaration… |
| `E0805` | `…` is not a declaration |
| `E0806` | `…` has no member `…` |
| `E0807` | `…::of` takes a value |
| `E0808` | `…::of` takes a `struct`, `enum`, `class` or interface value, not `…` |

## Compiling

| Code | Says |
|---|---|
| `E0901` | something `lunitte` cannot compile yet |
| `E0902` | the standard library does not parse (a fault of `lunitte`) |
| `E0904` | generic code is instantiated without end |
| `E0905` | there is no `fn main` |
| `E0906` | capabilities of `main` and tests name `args` or `args[n]` |
| `E0907` | a type nests too deeply: does a generic function call itself with a larger type? |
| `E0908` | what a cursor reads has no `meta`: it cannot be held with what `inspect` gives |
| `E0909` | `break` outside a loop |
| `E0910` | `main` and tests take nothing, `args: []Path` or `args: []str` |

## Names, mutability, capabilities and errors

| Code | Says |
|---|---|
| `E1001` | two `format`s with one name |
| `E1002` | two functions with one name |
| `E1003` | a `format` that does not exist |
| `E1004` | a name that is not defined |
| `E1005` | a change to something not declared `mut` |
| `E1006` | a file is touched without the capability to |
| `E1007` | `try` in a function that declares no errors |
| `E1008` | a checksum algorithm that is not supported |
| `E1009` | a type that does not exist |
| `E1010` | a `via` that names no codec |
| `E1011` | a `format` field that is not in scope |
| `E1012` | a `sig` that is not literal |
| `E1013` | a call that is not supported |

## Warnings

Those of `W01..` are only written by `lunitte lint`.

| Code | Says |
|---|---|
| `W0001` | `…` is deprecated: … |
| `W0002` | arm … of this `match` can never run |
| `W0101` | `…` is never used |
| `W0102` | `…` is `mut` and never changed |
| `W0103` | nothing reaches this statement |
| `W0104` | function `…` is never used |
| `W0105` | `…` is imported and never used |

---

*Last updated: 2026-12-31*

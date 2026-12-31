# Types

Rules: [specification](../specification/README.md) §6.

## Built-in

| Types | Notes |
|---|---|
| `u8` `u16` `u32` `u64` `u128` `i8` `i16` `i32` `i64` `i128` `usize` | Overflow stops the program |
| `Offset` `Length` `ByteCount` | A position, a size and a count of bytes: kept apart, converted with `as` |
| `f32` `f64` `f128` | `f128` has no arithmetic: convert it with `as f64` |
| `bool`, `str` | `str` is UTF-8 |
| `[]T`, `[N]T` | Lists and fixed arrays; `[]u8` is also written `ByteView` |
| `(A, B)`, `void` | Tuples, and no value |
| `T?` | `Some(v)` or `None`; there is no `null` |
| `&T`, `&mut T` | References |

## Your own

| Declaration | Value or reference | Inheritance |
|---|---|---|
| `struct` | value | none; add methods with `impl` |
| `class` | reference | one base (if `open` or `abstract`), many interfaces |
| `interface` | contract | may `extends` others and give default methods |
| `enum` | value | none |
| `format` | value read from bytes | `extends` another format |

```lunitte
interface Named {
    fn name(&self) -> str;
}

open class File_ implements Named {
    pub open fn name(&self) -> str { return "file"; }
}

class Image extends File_ {
    @override pub fn name(&self) -> str { return "image"; }
}

fn longest<T: Ord>(a: T, b: T) -> T {
    if a > b { return a; }
    return b;
}

fn halve(n: u32) -> u32? {
    if n % 2 == 0 { return Some(n / 2); }
    return None;
}

fn main() {
    let things: []Named = [File_ {}, Image {}];
    for thing in things { emit thing.name(); }
    emit longest(3, 9);
    match halve(8) {
        Some(half) -> emit half,
        None -> emit "odd",
    }
}
```

Errors are values of an `enum`, declared after `!` in a signature. A call to
such a function is taken with `try` or `match`; see the
[specification](../specification/README.md) §6.2.

# Syntax

How a program reads. The exact grammar is in the
[specification](../specification/README.md) §2 and §5.

```lunitte
// Comments run to the end of the line.
use std::File;                          // imports come first by convention

struct Point { x: i64, y: i64 }         // a value

enum Shape {                            // alternatives, with data
    Dot,
    Box(u64, u64),
}

fn area(shape: Shape) -> u64 {          // signatures are written out
    return match shape {                // `match` is exhaustive
        Dot -> 0,
        Box(w, h) if w == h -> w * w,
        Box(w, h) -> w * h,
    };
}

fn main() {
    let origin = Point { x: 0, y: 0 };  // types are inferred inside functions
    let mut total: u64 = 0;             // only `mut` can change
    for side: u64 in 1..=3 {
        total = total + area(Shape::Box(side, side));
    }
    while total > 10 {
        total = total - 10;
    }
    if total == 4 {
        emit ("done", origin, total);   // `emit` writes a value
    } else {
        emit total;
    }
}
```

* Statements end with `;`. Blocks use `{ }`.
* `::` reaches into a module, type or capability; `.` into a value.
* `try` passes an error up; `defer` runs when the scope is left.
* `@name(...)` before a declaration is an annotation. After `layout`, `sig` or a
  field name, `@` is an offset.
* `lunitte fmt` sets the style: there is nothing to configure.

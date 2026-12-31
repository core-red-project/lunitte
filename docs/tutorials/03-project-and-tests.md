# 3. A project with tests

A folder with a `Cosmos.toml` is a project. This one is
[`examples/shapes`](../../examples/shapes):

```toml
[project]
name = "shapes"
entry = "main.lun"
```

`geometry.lun` exports with `pub`:

```lunitte
// Shapes behind one interface.
pub interface Shape {
    fn area(&self) -> u64;
    fn describe(&self) -> str;
}

pub class Square implements Shape {
    pub let side: u64;
    pub fn area(&self) -> u64 { return self.side * self.side; }
    pub fn describe(&self) -> str { return "square"; }
}

pub class Rectangle implements Shape {
    pub let width: u64;
    pub let height: u64;
    pub fn area(&self) -> u64 { return self.width * self.height; }
    pub fn describe(&self) -> str { return "rectangle"; }
}

pub fn total(shapes: []Shape) -> u64 {
    let mut sum: u64 = 0;
    for shape in shapes {
        sum = sum + shape.area();
    }
    return sum;
}
```

`main.lun` imports what it uses, and tests it:

```text
// A project of two files: `lunitte run examples/shapes`,
// `lunitte test examples/shapes`.
use geometry::{Rectangle, Shape, Square, total};

fn sample() -> []Shape {
    return [Square { side: 3 }, Rectangle { width: 2, height: 5 }];
}

fn main() {
    for shape in sample() {
        emit (shape.describe(), shape.area());
    }
    emit total(sample());
}

@test
fn adds_the_areas() {
    assert(total(sample()) == 19);
}
```

```bash
lunitte run examples/shapes
lunitte test examples/shapes
```

* A file is a module; without `pub` a name stays in it.
* `@test` marks a function that `lunitte test` runs on its own.
* `lunitte test --native` runs the same tests built.

Dependencies and the rest of the manifest:
[projects guide](../guides/projects.md).
